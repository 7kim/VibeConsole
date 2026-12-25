#!/usr/bin/env python3
# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""Isolated installation/service-command checks. No real systemctl, output, MIDI or apps."""
import fcntl
import os
from pathlib import Path
import shutil
import subprocess
import signal
import sys
import tempfile
import time

from program import program

# v7.7 ticket 265: the whole check runs under bwrap, like scripts/check-terminal.py: /dev/input
# hidden (its daemon must not meet a connected controller), no journal, and its own network
# namespace, so its copies don't meet the running login service's per-user lock.
# v7.9 ticket 140: build first, once, before bwrap (it has no network), so the check never runs a
# stale binary. v9 ticket 151: its own copy, which this outer process removes at the end.
if os.environ.get("VIBECONSOLE_CHECK_IN_BWRAP") != "1":
    binary = program()
    if shutil.which("bwrap"):
        raise SystemExit(subprocess.run(
            ["bwrap", "--dev-bind", "/", "/", "--unshare-net", "--tmpfs", "/dev/input",
             "--tmpfs", "/run/systemd/journal", sys.executable, *sys.argv],
            env=os.environ | {"VIBECONSOLE_CHECK_IN_BWRAP": "1", "VIBECONSOLE_BINARY": str(binary)}).returncode)
    if os.environ.get("VIBECONSOLE_PTY_NO_BWRAP") != "1":
        raise SystemExit("bwrap not found: a connected controller could reach this check's daemon, so "
                         "nothing was run. Install it: sudo dnf install bubblewrap (or set "
                         "VIBECONSOLE_PTY_NO_BWRAP=1 on a machine with no input devices).")

else:
    binary = Path(os.environ["VIBECONSOLE_BINARY"])

# v7.8 ticket 63: install.sh's ticket lookup reads every subject style the repo uses.
lookup = Path(__file__).resolve().parent / "build-ticket.sh"
for subjects, ticket in [
    # v7.8 ticket 78: commits after the ticket commit are counted; at the ticket, no +N.
    ("emulate: a fix\nv7.8 ticket 38: x\nv7.7 271 y\n", "v7.8 ticket 38 +1"),
    ("7 Xbox: a fix\nCLAUDE.md: shorter\nv7.8 ticket 45: x\n", "v7.8 ticket 45 +2"),
    ("v7.8 tickets 61, 62: x\nv7.8 ticket 38: y\n", "v7.8 tickets 61, 62"),
    ("v7 128 x\n", "v7 128"),
    ("no ticket here\n", ""),
] + ([("mise 10: x\nv7 1 y\n", "mise 10")] if (lookup.parents[1] / "docs/mise/tickets").is_dir() else []):
    found = subprocess.run([lookup], input=subjects, capture_output=True, text=True, check=True).stdout
    assert found.strip() == ticket, (subjects, found)
# A clone without docs/ (git-ignored) still finds v<number> subjects.
with tempfile.TemporaryDirectory() as clone:
    (Path(clone) / "scripts").mkdir()
    shutil.copy(lookup, Path(clone) / "scripts")
    found = subprocess.run([Path(clone) / "scripts/build-ticket.sh"], input="v7.8 ticket 38: x\n",
                           capture_output=True, text=True, check=True).stdout
    assert found.strip() == "v7.8 ticket 38", found

# v9 ticket 151: a check's own copy of the build (scripts/program.py). The stand-in `cargo` makes
# a test-only build the first `bad` times, as a `cargo test` ending between build and copy would.
CHECK = "import program, sys; p = program.program(); print(p); sys.stdout.flush(); "
with tempfile.TemporaryDirectory(prefix="vibeconsole-program-") as directory:
    root = Path(directory)
    (root / "cargo").write_text(
        '#!/bin/sh\necho built >> "$CARGO_TARGET_DIR/builds"\nmkdir -p "$CARGO_TARGET_DIR/debug"\n'
        'out="$CARGO_TARGET_DIR/debug/vibeconsole"\nprintf \'#!/bin/sh\\necho version of $0\\n\' > "$out"\nchmod +x "$out"\n'
        'if [ "$(wc -l < "$CARGO_TARGET_DIR/builds")" -le "$BAD" ]; then echo "# real MIDI is not opened in tests" >> "$out"; fi\n')
    (root / "cargo").chmod(0o755)

    def check(bad, then="", **extra):
        """A check that gets its program, then runs `then`: (exit status, output, errors, builds)."""
        target = Path(tempfile.mkdtemp(dir=root))
        env = {k: v for k, v in os.environ.items() if k != "VIBECONSOLE_BINARY"}
        env |= {"PATH": f"{root}:{env['PATH']}", "CARGO_TARGET_DIR": str(target), "BAD": str(bad),
                "PYTHONDONTWRITEBYTECODE": "1"} | extra
        done = subprocess.run([sys.executable, "-c", CHECK + then], cwd=Path(__file__).resolve().parent, env=env,
                              capture_output=True, text=True, timeout=30)
        assert not list(target.glob("vibeconsole-check-*")), "a copy was left"
        builds = target / "builds"
        return done.returncode, done.stdout.splitlines(), done.stderr, len(builds.read_text().split()) if builds.exists() else 0

    swap = "import os; from pathlib import Path; Path(os.environ['CARGO_TARGET_DIR'], 'debug/vibeconsole').write_text('swapped'); assert 'swapped' not in p.read_text(); assert p.name == 'vibeconsole'"
    status, said, errors, builds = check(0, swap)
    assert status == 0 and builds == 1 and said == [f"version of {said[-1]}", said[-1]], (status, said, errors, builds)
    status, said, errors, builds = check(1)
    assert status == 0 and builds == 2 and len(said) == 2, (status, said, errors, builds)
    status, said, errors, builds = check(9)
    assert status != 0 and builds == 2 and said == [] and "build: " in errors and "test-only" in errors, (status, said, errors, builds)
    assert check(0, "raise AssertionError('failed')")[0] == 1
    for name in ("SIGINT", "SIGTERM", "SIGHUP"):  # Ctrl+C, `timeout`, a closed terminal
        assert check(0, f"import os, signal, time; os.kill(os.getpid(), signal.{name}); time.sleep(9)")[0] != 0
    chosen = root / "chosen"
    chosen.write_text("#!/bin/sh\necho chosen build\n")
    chosen.chmod(0o755)
    assert check(9, VIBECONSOLE_BINARY=str(chosen))[1] == ["chosen build", str(chosen)]
    print("program: PASS (own copy, a test-only build refused, no copy left)")

with tempfile.TemporaryDirectory(prefix="vibeconsole-install-") as directory:
    root = Path(directory)
    fake = root / "tools"
    fake.mkdir()
    log = root / "systemctl.log"
    systemctl = fake / "systemctl"
    systemctl.write_text("#!/usr/bin/python3\nimport os,sys\nwith open(os.environ['VIBECONSOLE_CHECK_LOG'],'a') as f: f.write(' '.join(sys.argv[1:])+'\\n')\n")
    systemctl.chmod(0o755)
    lsusb = fake / "lsusb"
    lsusb.write_text("#!/bin/sh\nexit 1\n")
    lsusb.chmod(0o755)
    pkexec = fake / "pkexec"
    pkexec.write_text("#!/bin/sh\nexit 126\n")
    pkexec.chmod(0o755)
    env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(root / "config"),
               XDG_RUNTIME_DIR=str(root), PATH=str(fake) + ":" + os.environ["PATH"],
               XDG_DATA_HOME=str(root), XDG_DATA_DIRS=str(root), VIBECONSOLE_CHECK_LOG=str(log))
    path = root / "config/vibeconsole/mappings.tsv"
    path.parent.mkdir(parents=True)
    saved = b"vibeconsole-mappings-v1\n09e8:1049\tnote\t10\t36\thold\tShift\n"
    path.write_bytes(saved)

    def run(*args, ok=True):
        result = subprocess.run([binary, *args], env=env, capture_output=True, timeout=3)
        assert (result.returncode == 0) == ok, result.stderr
        return result

    installed = root / ".local/bin/vibeconsole"
    unit = root / "config/systemd/user/vibeconsole.service"
    run("install")
    assert installed.is_file() and installed.stat().st_mode & 0o111
    assert not unit.exists() and not log.exists()
    subprocess.run([installed, "--help"], env=env, check=True, stdout=subprocess.DEVNULL)
    # mise ticket 10: install-skills writes every skill once, then nothing; a changed one is
    # backed up, then replaced.
    skills = root / ".claude/skills"
    first = run("install-skills").stdout.decode()
    assert "files written into" in first and (skills / "vibeconsole/SKILL.md").is_file(), first
    # v7.9 ticket 85: the copy Codex and Oh My Pi read.
    agents = root / ".agents/skills/vibeconsole/SKILL.md"
    assert agents.read_bytes() == (skills / "vibeconsole/SKILL.md").read_bytes(), first
    assert b"already installed; nothing changed" in run("install-skills").stdout
    release = skills / "vibeconsole-release/SKILL.md"
    shipped = release.read_bytes()
    release.write_text("an older copy\n")
    run("install-skills")
    assert release.read_bytes() == shipped
    backups = list(release.parent.glob("SKILL.md.bak-vibeconsole-*"))
    assert len(backups) == 1 and backups[0].read_text() == "an older copy\n", backups
    staging = installed.with_suffix(".new")
    staging.write_text("occupied by another install")
    run("install", ok=False)
    assert staging.read_text() == "occupied by another install"
    staging.unlink()
    with (root / "vibeconsole.lock").open("r+") as owner:
        fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
        refused = run("configure", ok=False).stderr
        assert b"Startup: another VibeConsole owns MIDI/keyboard/configuration" in refused
    legacy = run("startup-enable", "--feedback", "--start-flow")
    assert b"Legacy startup-enable flags ignored" in legacy.stdout
    assert 'daemon\n' in unit.read_text()
    assert '--feedback' not in unit.read_text() and '--start-flow' not in unit.read_text()
    daemon = subprocess.Popen([binary, "daemon", "--feedback", "--start-flow"], env=env,
                              stdin=subprocess.DEVNULL, start_new_session=True,  # as at login: no terminal
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        time.sleep(0.1)
        assert daemon.poll() is None, daemon.communicate()
        daemon.send_signal(signal.SIGTERM)
        _, journal = daemon.communicate(timeout=3)
        assert b"Legacy daemon flags ignored" in journal
    finally:
        if daemon.poll() is None:
            daemon.kill()
            daemon.wait(timeout=3)
    # The refused configure first checks whether the login service holds the lock (the fake
    # says it's active), pauses it, finds the lock still held, and starts it again on exit.
    assert log.read_text().splitlines() == [
        "--user is-active --quiet vibeconsole.service",
        "--user stop vibeconsole.service",
        "--user start vibeconsole.service",
        "--user daemon-reload",
        "--user enable vibeconsole.service",
    ]
    for cmd in ("startup-start", "startup-status", "startup-stop", "startup-disable"):
        run(cmd)
    managed = unit.read_text()
    verification = root / "vibeconsole.service"
    verification.write_text(managed.replace('%h/.local/bin/vibeconsole', str(binary)))
    verified = subprocess.run(["systemd-analyze", "--user", "verify", verification], capture_output=True, timeout=5)
    assert verified.returncode == 0, verified.stderr
    unit.write_text("[Unit]\nDescription=Unmanaged\n")
    run("startup-enable", ok=False)
    run("uninstall", ok=False)
    assert unit.read_text() == "[Unit]\nDescription=Unmanaged\n"
    unit.write_text(managed)
    run("uninstall")
    assert not unit.exists() and not installed.exists()
    assert path.read_bytes() == saved
    assert log.read_text().splitlines()[-2:] == ["--user disable --now vibeconsole.service", "--user daemon-reload"]
    print("installation: PASS (isolated install/remove, opt-in service requests, owner conflict, preserved mappings)")

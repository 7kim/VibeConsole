# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 174: the real binary's Install and Remove for Claude Code's and Codex's hooks.
Run: uv run scripts/emulate/check-remove-hooks.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap, a home of its own; no emulator started, no agent
run): 3 Agents › Claude Code and Codex offer Remove only while something of VibeConsole's is in
the file; Install then Remove gives the user's own settings back, key order, permissions and status
line included, with a backup each time; doctor then says the hooks are missing.
"""
import json
from pathlib import Path
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive, row_of  # noqa: E402
from run import BINARY, hide  # noqa: E402

THEIRS = {
    "Claude Code": (".claude/settings.json", {
        "model": "opus", "statusLine": {"type": "command", "command": "~/my-line.sh", "padding": 2},
        "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify-send done"}]}], "PreCompact": []},
        "env": {"MINE": "1"}}),
    "Codex": (".codex/hooks.json", {
        "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "notify-send done"}]}]}, "mine": True}),
}


def doctor(home, folder):
    """`doctor --all`'s hook lines, by tool, with nothing of this session's but PATH's system part."""
    fake = folder / "doctor-bin"
    fake.mkdir(exist_ok=True)
    for name in ("lsusb", "systemctl"):  # no real controller or login service is asked
        (fake / name).write_text("#!/bin/sh\nexit 1\n")
        (fake / name).chmod(0o755)
    env = {"HOME": str(home), "PATH": f"{fake}:/usr/bin:/bin", "XDG_RUNTIME_DIR": str(home / "run")}
    said = subprocess.run([*hide(), "--tmpfs", "/dev/snd", "--unshare-net", BINARY, "doctor", "--all"], env=env,
                          capture_output=True, text=True, timeout=60).stdout
    return {tool: next(line for line in said.splitlines() if f"{tool} status hooks: " in line) for tool in THEIRS}


def page(d, tool):
    d.type("3")
    mark = d.mark()
    d.pick(f"{tool} · CLI")
    d.wait(f"{tool} status hooks: ", since=mark)
    time.sleep(0.5)


def main():
    with Drive(size=(170, 60)) as d:
        home = d.run.dir
        for name, settings in THEIRS.values():
            (home / name).parent.mkdir(parents=True)
            (home / name).write_text(json.dumps(settings))
            (home / name).chmod(0o600)
        d.wait("1 Live", 15)
        for tool, (name, settings) in THEIRS.items():
            file = home / name
            backups = lambda: sorted(file.parent.glob(f"{file.name}.bak-vibeconsole-*"))  # noqa: B023,E731
            page(d, tool)
            assert row_of(d.screen(), "Remove") is None, "Remove with nothing of ours there"
            mark = d.mark()
            d.pick("Install (merge, with backup)")
            d.wait("Installed in ", since=mark)
            d.type("esc")
            installed = file.read_text()
            assert f"vibeconsole agent-event {file.parent.name[1:]}" in installed
            assert ("vibeconsole statusline" in installed) == (tool == "Claude Code")
            assert json.dumps(settings) in [b.read_text() for b in backups()], "the first file is kept"
            made = len(backups())
            assert "installed (" in doctor(home, home.parent)[tool]

            page(d, tool)
            mark = d.mark()
            d.pick("Remove")
            d.wait("Removed from ", since=mark)
            d.type("esc")
            # The same text: the same JSON in the same key order.
            assert json.dumps(json.loads(file.read_text())) == json.dumps(settings), file.read_text()
            assert file.stat().st_mode & 0o777 == 0o600
            assert len(backups()) == made + 1 and installed in [b.read_text() for b in backups()]
            assert not (home / ".config/vibeconsole/statusline-command").exists()
            line = doctor(home, home.parent)[tool]
            assert "missing " in line, line
            page(d, tool)
            assert row_of(d.screen(), "Remove") is None, "Remove still offered"
            d.type("esc")
            print(f"ok: {tool}: installed, removed, {name} is the user's own again; doctor: {line.strip()}")


main()

# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 11: the real binary on a config folder of the version before (mappings.json v24,
devices.json v14, agents.json v4 and lights.json v5), in a temporary folder.
Run: uv run scripts/emulate/check-config-upgrade.py

Checks: the start says the config's warning; `config check` names what the next save changes and
leaves every file as it is; Remove several removes two pads with one question; that save keeps the
old files byte for byte in history; `config restore` is refused while VibeConsole holds its lock,
asks first, and brings the old files back, naming the pad whose prompt was renamed since the
upgrade (ticket 138). Nothing reaches the real config or service: the
commands run with the folder as their home and their own network namespace (the owner lock)."""
import fcntl
import json
import os
from pathlib import Path
import pty
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import BINARY, mapping, saved_mappings  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
NAMES = ["", "Editor"] + [""] * 6


def files_in(config):
    return {p.name: p.read_bytes() for p in config.glob("*.json")}


def main():
    ram = load_programs()[1]  # the program the Akai emulator selects
    pads = [mapping(0, f"Bank A Pad {n}", "note", ram[0x10] + 1, ram[0x24 + (n - 1) * 3], keys)
            for n, keys in enumerate(("F1", "F2", "F1"), 1)]
    pads.append(mapping(0, "Bank A Pad 4", "note", ram[0x10] + 1, ram[0x24 + 9], None, "trigger",
                        "prompt:review:claude:paste"))
    old = {"version": 24, "vars": [], "mappings": pads, "profiles": [], "lock": None, "favourites": [],
           "single_use": [], "prompt_categories": [], "sequences": [], "step_sequences": []}
    # v9 ticket 17: an agent's folder and a light's folder, of a time before projects.
    agents = {"version": 4, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
              "agent_dir": None, "agents": [{"name": "claude", "launch": "claude", "window": "claude", "dir": "/tmp",
                                             "octave": 1, "host": "tmux", "session": None}]}
    lights = json.loads((ROOT / "core/defaults/lights.json").read_text())
    lights |= {"version": 5, "folders": [{"folder": "/tmp", "octave": 2}, {"folder": "/usr", "octave": -1}]}
    files = {"mappings.json": old, "agents.json": agents, "lights.json": lights}
    with Drive(akai=True, files=files, devices={"xbox_programs": NAMES}, size=(200, 40)) as d:
        d.wait("send the same shortcut, F1", 15)
        print("ok: the start says two pads send F1")
        config = d.run.dir / ".config/vibeconsole"
        prompts = config / "prompts"
        prompts.mkdir(exist_ok=True)
        (prompts / "review").write_text("Review it.\n")
        runtime = d.run.dir / "own-runtime"
        runtime.mkdir(mode=0o700)
        env = {k: v for k, v in os.environ.items() if not k.startswith("XDG_")}
        env |= {"HOME": str(d.run.dir), "XDG_RUNTIME_DIR": str(runtime)}

        def command(word, answer=None):
            master, slave = pty.openpty()
            child = subprocess.Popen(["bwrap", "--dev-bind", "/", "/", "--unshare-net", BINARY, "config", word],
                                     env=env, stdin=slave, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            os.close(slave)
            if answer:
                os.write(master, answer)
            said = child.communicate(timeout=10)[0].decode()
            os.close(master)
            return child.returncode, said

        before = files_in(config)
        code, said = command("check")
        assert code == 0, said
        for line in ("devices.json: version 14; the next save makes it version 15",
                     "mappings.json: version 24; the next save makes it version 29",
                     "each agent's own folder becomes a project", "each light folder becomes a project",
                     "4 assignments move under Program 1", "Warning: Program 1: Bank A Pad 1 and Bank A Pad 3"):
            assert line in said, (line, said)
        assert files_in(config) == before and not (config / "history").exists(), "config check changed something"
        print("ok: config check names both version changes and changes nothing")

        d.type("2")
        d.pick("/configure")
        d.wait("Saved assignments")
        d.type("tab")  # the second box
        d.pick("Remove saved assignment")
        d.pick("Remove several…")
        d.wait("0 of 4 marked")
        d.type("space", "down", "space", "enter")
        d.wait("Remove 2 assignments?")
        assert files_in(config) == before, "saved before the question was answered"
        d.pick("Remove 2 assignments")
        deadline = time.monotonic() + 5
        while (config / "mappings.json").read_bytes() == before["mappings.json"]:
            assert time.monotonic() < deadline, "\n".join(d.screen())
            time.sleep(0.05)
        time.sleep(0.5)
        saved = json.loads((config / "mappings.json").read_text())
        assert saved["version"] == 29 and len(saved_mappings(config / "mappings.json")) == 2, saved
        assert [p["name"] for p in saved["xbox"]["programs"]] == NAMES, "the Xbox names moved with it"
        saved = json.loads((config / "agents.json").read_text())
        projects = {p["folder"]: (p["name"], p["light"]) for p in saved["projects"]}
        assert set(projects) == {"/tmp", "/usr"} and [light for _, light in projects.values()] == [2, -1], projects
        assert saved["agents"][0]["project"] == projects["/tmp"][0], saved
        assert "folders" not in json.loads((config / "lights.json").read_text())
        print("ok: the agent's folder and the light folders became projects")
        copies = list((config / "history").glob("before-upgrade-*"))
        assert len(copies) == 1 and files_in(copies[0]) == before, copies
        print("ok: Remove several removed two pads in one save; the old files are kept as they were")

        d.type("esc", "4")
        d.pick("review")
        d.pick("Rename")
        d.wait("New name")
        d.type("2", "enter")
        deadline = time.monotonic() + 5
        while b"prompt:review2:" not in (config / "mappings.json").read_bytes():
            assert time.monotonic() < deadline, "\n".join(d.screen())
            time.sleep(0.05)
        time.sleep(0.5)
        in_prompts = lambda: {p.relative_to(prompts): p.read_bytes() for p in prompts.rglob("*") if p.is_file()}
        kept = in_prompts()

        new = files_in(config)
        with open(runtime / "vibeconsole.lock", "w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            code, said = command("restore", b"yes\n")
        assert code != 0 and "owns MIDI/keyboard/configuration" in said, said
        code, said = command("restore", b"no\n")
        assert code == 0 and "Nothing changed." in said, said
        assert files_in(config) == new
        code, said = command("restore", b"yes\n")
        assert code == 0 and "Restored." in said, said
        assert files_in(config) == before, "the old files aren't back"
        aside = list((config / "history").glob("before-restore-*"))
        assert len(aside) == 1 and files_in(aside[0]) == new, aside
        print("ok: config restore is refused while VibeConsole runs, asks, and brings the old files back")
        warned = [line for line in said.splitlines() if line.startswith("Warning: ")]
        assert len(warned) == 1 and "prompt review has no file in" in warned[0], said
        assert warned[0].endswith("used by Program 1 Bank A Pad 4"), said
        assert in_prompts() == kept and Path("review2") in kept, "the prompts folder changed"
        assert warned[0] in command("check")[1], "config check says it in other words"
        (prompts / "review2").rename(prompts / "review")
        code, said = command("restore", b"yes\n")
        assert code == 0 and said.rstrip().endswith("install the earlier version first."), said
        print("ok: it names the pad whose prompt was renamed, and says nothing more once the file is there")


if __name__ == "__main__":
    main()

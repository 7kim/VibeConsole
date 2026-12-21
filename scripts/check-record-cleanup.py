# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""v9 ticket 65: record-slash-commands.py's cleanup, on a throwaway home with stand-in `claude`
and `codex` commands: only this run's folder is named to them, and whatever they leave is reported.

Run: uv run scripts/check-record-cleanup.py
"""
import importlib.util
import json
import os
from pathlib import Path
import tempfile

spec = importlib.util.spec_from_file_location("recorder", Path(__file__).with_name("record-slash-commands.py"))
recorder = importlib.util.module_from_spec(spec)
spec.loader.exec_module(recorder)

MINE, OTHER = "01a29991-38e1-7022-903a-b2e0125811d8", "01a29991-84ad-7d11-97ed-5d69a678e095"

with tempfile.TemporaryDirectory() as tmp:
    home = Path(tmp)
    root = Path("/tmp/vc-slash-a_b")
    os.environ.update(HOME=tmp, PATH=f"{tmp}/bin:/usr/bin:/bin")
    os.environ.pop("CODEX_HOME", None)
    (home / "bin").mkdir()
    for name in ("claude", "codex"):
        (home / "bin" / name).write_text(f'#!/bin/sh\necho "{name} $*" >> "$HOME/calls"\n. "$HOME/act-{name}"\n')
        (home / "bin" / name).chmod(0o755)

    project = home / ".claude/projects/-tmp-vc-slash-a-b-work-claude"
    project.mkdir(parents=True)
    config = home / ".claude.json"
    config.write_text(json.dumps({"projects": {f"{root}/work-claude": {}, "/home/x": {}}}))
    day = home / ".codex/sessions/2026/12/22"
    day.mkdir(parents=True)
    for sid, cwd in ((MINE, f"{root}/work-codex"), (OTHER, f"{root}/work-codex-2")):
        (day / f"rollout-{sid}.jsonl").write_text(json.dumps({"payload": {"id": sid, "cwd": cwd}}) + "\n")
    (day / "rollout-broken.jsonl").write_text("not json\n")

    # Both commands fail: everything of this run's is reported, with what they said.
    for name in ("claude", "codex"):
        (home / f"act-{name}").write_text("echo refused >&2; exit 1\n")
    left = "\n".join(recorder.clean_up(root))
    for part in (str(project), f"entry for {root}/work-claude", MINE, "refused"):
        assert part in left, (part, left)
    assert OTHER not in left, left
    assert (home / "calls").read_text().splitlines() == [
        f"claude purge --yes {root}/work-claude",
        f"codex delete --force {MINE}",
    ]

    # A ~/.claude.json that doesn't parse is reported and not written.
    config.write_text('{"projects": {')
    assert "can't be read" in "\n".join(recorder.clean_up(root))
    assert config.read_text() == '{"projects": {'

    config.write_text('{"projects": null}')
    assert "can't be read" in "\n".join(recorder.clean_up(root))

    # Nothing of the run's own to find, but Claude's command failed: still reported.
    config.write_text('{"projects": {}}')
    project.rmdir()
    assert "refused" in "\n".join(recorder.clean_up(root))
    project.mkdir()

    # Both work: nothing is left to report.
    (home / "act-claude").write_text(f'rm -r "{project}"; echo \'{{"projects": {{"/home/x": {{}}}}}}\' > "{config}"\n')
    (home / "act-codex").write_text(f'rm "{day}/rollout-$3.jsonl"\n')
    assert recorder.clean_up(root) == []
    assert (day / f"rollout-{OTHER}.jsonl").exists()

    # The run stopped before either agent started: Claude's "nothing here" isn't a failure.
    (home / "act-claude").write_text('echo "No Claude Code project data found for x"; exit 1\n')
    assert recorder.clean_up(root) == []

print("record cleanup: ok")

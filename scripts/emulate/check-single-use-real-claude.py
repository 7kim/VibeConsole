# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 developer test 15 (single-use prompts and Done) with a real Claude Code (real_codex.py: the
real binary, not --emulated, isolated; stop the login service first and start it again after).
Run: uv run scripts/emulate/check-single-use-real-claude.py

Claude in a tmux server of the run's own (real_codex.claude). Pad 1 of a non-Akai emulated MIDI
port sends the single-use prompt oncetest to claude. Checks: the prompt reaches Claude and the
notice ends "single use: moved to Prompts › Done as oncetest, 1 assignment(s) cleared"; pad 1
again sends nothing; 4 Prompts › Done › oncetest › Read shows a note naming claude, the time and
the session id Claude's hooks reported; Restore puts oncetest back as a normal prompt.
"""
import json
from pathlib import Path
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import akai  # noqa: E402
import real_codex  # noqa: E402
from real_codex import pane, pick, until  # noqa: E402

RAM = akai.load_programs()[0]
TEXT = "Say hi in one word."


def main():
    root = Path(tempfile.mkdtemp(prefix="vc-once-"))
    home = root / "home"
    agents = real_codex.claude(root, home, root / "work")
    pad = real_codex.pad(RAM, 0) | {"action": "prompt:oncetest:claude:enter"}
    r = real_codex.Real(home, agents, [pad], {"oncetest": TEXT + "\n"}, extra={"version": 19, "single_use": ["oncetest"]})
    cfg, log = home / ".config/vibeconsole", home / "tmux-calls.log"
    pastes = lambda: [l for l in log.read_text().splitlines() if "paste-buffer" in l]  # noqa: E731
    try:
        r.connect()
        real_codex.claude_ready(r, home)
        mark = len(r.data)
        r.midi.pad(1, velocity=60)
        done = "single use: moved to Prompts › Done as oncetest, 1 assignment(s) cleared"
        r.wait(done, 15, since=mark)
        until("Claude got it", lambda: TEXT in pane(), 10)
        print("2 ok: Live:", " ".join(next(l for l in r.screen() if "single use:" in l).split()))
        state = home / "run/vibeconsole/agent-claude"
        until("Claude's reply", lambda: state.read_text() == "finished\n" and pane().count("●") >= 2, 90)
        n = len(pastes())
        mark = len(r.data)
        r.midi.pad(1, velocity=60)
        time.sleep(3)
        assert len(pastes()) == n, pastes()[n:]
        assert TEXT not in pane().split(TEXT, 1)[1], "sent twice"
        print("2 ok: pad 1 again: nothing sent; Live after:", r.flat(mark)[-160:])
        assert not (cfg / "prompts/oncetest").exists() and (cfg / "prompts/done/oncetest").exists()
        session = (home / "run/vibeconsole/last-session-claude").read_text().split()[0]  # then its program
        r.type("4")
        pick(r, "Done")
        pick(r, "oncetest")
        pick(r, "Read")
        r.wait("Note:", 5)
        note = (cfg / "prompts/done/notes/oncetest").read_text()
        shown = " ".join(r.flat().split("Note:", 1)[1].split()[:40])
        print("3 Read shows: Note:", shown)
        assert "claude" in note and session in note, (note, session)
        print(f"3 ok: the note names claude and Claude's session {session}")
        pick(r, "Back")
        pick(r, "oncetest")
        pick(r, "Restore")
        until("restored", lambda: (cfg / "prompts/oncetest").exists(), 5)
        time.sleep(1)  # Done is empty: back on 4 Prompts' list
        assert (cfg / "prompts/oncetest").exists() and not (cfg / "prompts/done/oncetest").exists()
        single = json.loads((cfg / "mappings.json").read_text()).get("single_use")
        row = next((" ".join(l.split()) for l in r.screen() if "oncetest" in l), None)
        print("3 Restore: 4 Prompts row:", row, "| single_use:", single)
        assert "oncetest" not in single and row and "single use" not in row.lower(), (row, single)
        print("3 ok: oncetest is back in 4 Prompts as a normal prompt")
    finally:
        r.close()
        real_codex.tmux("kill-server")
        print("run folder:", root)


if __name__ == "__main__":
    main()

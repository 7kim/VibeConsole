# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 13: the real binary shows one state per agent, and says what Orca said of a send.
Run: uv run scripts/emulate/check-agent-state.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; herdr and Orca are recorded, never run). A
herdr agent whose report is 4 minutes old (the limit set to 2), and that herdr does not list, reads
STATUS UNKNOWN on 1 Live and 3 Agents, with the age on 3 Agents; a new report counts at once, and
with none, herdr's own word does.
An Orca agent's status signal (v9 ticket 19) shows its state, who said it and why under its row; an
older one changes nothing.
A folder outside the list that only Orca knows shows Orca's word (v9 ticket 152; no last-status.json
there); beside a hook's report the newer of the two counts, and the row says whose it is.
Then a pad sends a prompt to an Orca agent: the notice says "turn started" only when Orca's receipt
does, and "turn start not confirmed" when it doesn't.
"""
import json
import os
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402

RAM = load_programs()[1]  # Program 1, as check-agent-knob-notice.py
PAD = {"context": 0, "label": "Bank A Pad 1", "input": "pad", "message": "note", "channel": RAM[0x10] + 1,
       "id": RAM[0x24 + 3 * 0],
       "direction": 0, "behavior": "trigger", "keys": None, "octave": None, "tempo": None, "arp": None,
       "action": "prompt:hello:orc:enter", "risky": False, "status": False}


def agent(name, host, octave, folder=None):
    return {"name": name, "launch": "claude", "window": name, "dir": folder, "octave": octave, "host": host}


FILES = {"mappings.json": {"version": 11, "vars": [], "mappings": [PAD], "profiles": [], "lock": None,
                           "favourites": [], "sequences": [], "step_sequences": []},
         "agents.json": {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
                         "agent_dir": None, "agents": [agent("solo", "herdr", 1), agent("orc", "orca", 2, "/srv/app")]},
         # Reports from before this computer started don't count, so a short limit: 2 minutes.
         "settings.json": json.loads((Path(__file__).resolve().parents[2] / "core/defaults/settings.json").read_text())
         | {"stale_after_minutes": 2},
         "lights.json": json.loads((Path(__file__).resolve().parents[2] / "core/defaults/lights.json").read_text())
         | {"other": {"on": True, "octave": 2}}}


def line(d, name):
    return next((" ".join(l.split()) for l in d.screen() if f"{name} · " in l or f"● {name} " in l), "")


def until(d, tab, text, name="solo"):
    d.type(tab)
    deadline = time.monotonic() + 8
    while text not in line(d, name):
        assert time.monotonic() < deadline, f"no {text!r} on {name}'s line:\n" + "\n".join(d.screen())
        time.sleep(0.2)
    print(f"ok: page {tab}:", line(d, name))


def main():
    with Drive(akai=True, files=FILES, size=(160, 45)) as d:
        d.wait("RUNNING", 20)
        state = d.run.dir / "run/vibeconsole/agent-solo"
        state.parent.mkdir(parents=True, exist_ok=True)

        def report(minutes):
            state.write_text("thinking\n")
            at = time.time() - 60 * minutes
            os.utime(state, (at, at))

        for minutes, word, aged in [(4, "STATUS UNKNOWN", "STATUS UNKNOWN, last report 4 min ago"),
                                    (0, "WORKING", "WORKING")]:
            report(minutes)
            until(d, "3", aged)
            until(d, "1", word)
        state.unlink()  # no report of its own: herdr's word counts
        there = {"address": "t1", "name": "solo", "state": "live", "pid": 1, "labels": {}, "argv": ["claude"],
                 "foreground": {"name": "claude", "cwd": "/srv/solo"}, "status": {"state": "blocked"},
                 "status_ms": int(time.time() * 1000)}
        (d.run.dir / "answers.tsv").write_text(
            f'{json.dumps(["herdr-core", "events", "--json"])}\t{json.dumps({"terminals": [there]})}\n')
        until(d, "3", "NEEDS INPUT")
        until(d, "1", "NEEDS INPUT")
        ask = next(c for c in map(json.loads, d.recorded("tools.log")) if c[-3:] == ["worktree", "ps", "--json"])
        for age, word, why in [(5, "DECISION", "from its status signal: asks permission: Apply 3 to add?"),
                               (90, "WORKING", "from Orca")]:
            now = int(time.time() * 1000)
            one = {"agentType": "claude", "paneKey": "tab1:pane1", "hasLivePty": True, "state": "working",
                   "updatedAt": now - 30_000, "programStatus": {"state": "blocked", "kind": "permission",
                   "message": "Apply 3 to add?", "observedAt": now - age * 1000}}
            live = {"ok": True, "result": {"hostScope": {"hostIds": ["local"]}, "worktrees": [
                {"hostId": "local", "path": "/srv/app", "repo": "app", "agents": [one]}]}}
            (d.run.dir / "answers.tsv").write_text(f"{json.dumps(ask)}\t{json.dumps(live)}\n")
            until(d, "1", word, "orc")
            d.wait(why, 8)
            print(f"ok: under it: {why}")
        assert not (d.run.dir / ".config/orca/agent-hooks/last-status.json").exists()
        side = d.run.dir / "run/vibeconsole/session-side"
        # Orca's word and the hook's report, seconds old; no hook at first.
        for orca, hook, word, why in [(5, None, "WORKING", "from Orca"), (90, 20, "INPUT", "from its hook"),
                                      (30, 60, "WORKING", "from Orca")]:
            if hook:
                staged = side.with_name("staged")
                staged.write_text("needs-input\t0\tclaude\t/srv/side\ttab2:pane2\n")
                os.utime(staged, (time.time() - hook,) * 2)
                staged.rename(side)
            one = {"agentType": "claude", "paneKey": "tab2:pane2", "hasLivePty": True, "state": "working",
                   "updatedAt": int(time.time() * 1000) - orca * 1000}
            live = {"ok": True, "result": {"hostScope": {"hostIds": ["local"]}, "worktrees": [
                {"hostId": "local", "path": "/srv/side", "repo": "side", "agents": [one]}]}}
            (d.run.dir / "answers.tsv").write_text(f"{json.dumps(ask)}\t{json.dumps(live)}\n")
            until(d, "1", word, "claude")
            deadline = time.monotonic() + 8
            while not any(why in l for l in d.screen()):
                assert time.monotonic() < deadline, "\n".join(d.screen())
                time.sleep(0.2)
            print(f"ok: the folder's row: {why}")
        side.unlink()
        prompts = d.run.dir / ".config/vibeconsole/prompts"
        prompts.mkdir(exist_ok=True)
        (prompts / "hello").write_text("Say hello\n")
        program = next(c[3] for c in map(json.loads, d.recorded("tools.log")) if "worktree" in c)
        listed = {"ok": True, "result": {"terminals": [
            {"handle": "term_9", "worktreePath": "/srv/app", "agentIdentity": "claude"}]}}
        send = [program, "terminal", "send", "--terminal", "term_9", "--text", "Say hello", "--enter",
                "--wait-submit", "2", "--json"]
        for stages, says in [(["input_accepted", "turn_started"], "turn started"),
                             (["input_accepted"], "turn start not confirmed")]:
            receipt = {"ok": True, "result": {"send": {"handle": "term_9", "accepted": True, "prompt": {
                "requestId": "r", "provider": "claude", "stages": stages, "observation": "supported"}}}}
            answers = {json.dumps([program, "terminal", "list", "--json"]): listed, json.dumps(send): receipt}
            (d.run.dir / "answers.tsv").write_text("".join(f"{k}\t{json.dumps(v)}\n" for k, v in answers.items()))
            before, mark = len(d.recorded("tools.log")), d.mark()
            d.akai.pad(1)
            try:
                d.wait(f"Prompt hello sent to orc in Orca · {says}", 8, since=mark)
            except AssertionError:
                print("\n".join([*d.recorded("tools.log")[before:], *d.screen()]))
                raise
            sends = [l for l in d.recorded("tools.log")[before:] if '"send"' in l]
            assert len(sends) == 1, sends
            print(f"ok: sent once; the notice says {says}")


if __name__ == "__main__":
    main()

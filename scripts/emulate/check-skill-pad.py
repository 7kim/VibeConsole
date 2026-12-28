# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 99: a new skill goes on a pad in the same save, on the real binary.
Run: uv run scripts/emulate/check-skill-pad.py (VIBECONSOLE_BINARY=… for the installed build)

In drive.py's sandbox (--emulated, bwrap; the default agent, `wl-paste` and `rex` are recorded and
answered from answers.tsv, never run). 0 AI › Create a skill: the preview puts it on an occupied pad,
which it names and replaces on a yes. One save writes the skill, its prompt and the assignment, and
the pad's next press, without a restart, sends the prompt with the highlighted text to the Rex agent.
"""
import importlib.util
import json
import os
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import saved_mappings  # noqa: E402
from xbox import vibeconsoles  # noqa: E402

spec = importlib.util.spec_from_file_location("rex", Path(__file__).with_name("check-rex-agent.py"))
rex = importlib.util.module_from_spec(spec)
spec.loader.exec_module(rex)
REX, OFF = rex.REX, rex.OFF

OLD = {**rex.PAD, "behavior": "tap", "keys": "F9", "action": "shortcut"}
FILES = {**rex.FILES, "mappings.json": {**rex.FILES["mappings.json"], "mappings": [OLD]}}
TEXT = "error[E0382]: use of moved value"
REPLY = ("skill\texplain-this\ndescription\tUse when the user wants a highlighted text explained.\n"
         "reads\tselection\nbody\nExplain the text in two sentences.\nend body\n")


def until(what, why, seconds=10):
    end = time.monotonic() + seconds
    while not (got := what()):
        assert time.monotonic() < end, why()
        time.sleep(0.1)
    return got


def main():
    os.environ["VIBECONSOLE_REX"] = "tee"  # the run itself is the process with the agent's mark
    with Drive(akai=True, files=FILES, size=(160, 50)) as d:
        check(d, next(int(pid) for pid, _, of in vibeconsoles() if of == str(d.run.dir)))


def check(d, pid):
    ours = json.loads(json.dumps(REX["process"]))
    ours["child"]["pid"] = pid
    event = json.loads(json.dumps(next(e for e in REX["events"] if "program_status_changed" in json.dumps(e))))
    event["payload"]["event"]["payload"]["payload"] = rex.record("idle")
    known = [(rex.LS, REX["ls"]), (["rex", "block", OFF, "ls", "-s", rex.SESSION, "--json"], REX["blocks"]),
             (rex.call("process"), ours), (rex.call("modes"), REX["modes"]),
             (rex.call("program_status"), {"records": []}), (rex.EVENTS, event)]
    answers = "".join(f"{json.dumps(c)}\t{json.dumps(said)}\n" for c, said in known)
    (d.run.dir / "reply").write_text(REPLY)
    (d.run.dir / "answers.tsv").write_text(answers)
    config = d.run.dir / ".config/vibeconsole"
    skill, prompt = config / "skills/explain-this", config / "prompts/explain-this"

    def shown():
        return "\n".join(d.screen())

    def ask():
        d.type("0")
        d.pick("Create a skill")
        d.wait("What should the skill do?")
        d.type("explain what I highlighted", "enter")

    # Asked once without an answer, to learn the exact call; then again with one.
    d.wait("RUNNING", 20)
    ask()
    call = until(lambda: next((c for c in d.recorded("tools.log") if "Write the skill." in c), None), shown)
    (d.run.dir / "answers.tsv").write_text(f"{answers}{call}\tfile:reply\n")
    time.sleep(0.5)
    d.type("esc")
    assert not skill.exists() and not prompt.exists()
    mark = d.mark()
    ask()
    d.wait("Put it on a pad or button too", 10, since=mark)
    d.pick("Put it on a pad or button too")
    d.wait("press then release one control", since=mark)
    d.no_keys_during(lambda: d.akai.pad(1), what="Learn")
    d.pick("Use observed control")
    d.pick("Normal / soft press")
    until(lambda: "Replace it?" in shown(), shown)
    assert "does F9 now" in shown(), shown()
    print("ok: the pad's F9 is shown before it is replaced")
    d.pick("Replace")
    d.pick("tee")
    d.pick("Paste and Enter")
    until(lambda: "It replaces F9." in shown(), shown)
    assert not skill.exists() and not prompt.exists()
    print("ok: the preview names the pad, the agent and what is replaced; nothing is saved yet")
    d.pick("Save both")
    until(lambda: "Saved the skill explain-this" in shown(), shown)
    d.type("enter")
    [saved] = saved_mappings(config / "mappings.json")
    assert saved["action"] == "prompt:explain-this:tee:enter", saved
    assert (skill / "SKILL.md").is_file() and "${SELECTION}" in prompt.read_text()
    print("ok: one save wrote the skill, its prompt and the pad")

    d.type("1")
    time.sleep(1)
    d.akai.pad(1)  # the first press asks for the highlighted text, which nothing answers yet
    paste = until(lambda: next((c for c in d.recorded("tools.log") if '"wl-paste"' in c), None), shown)
    with (d.run.dir / "answers.tsv").open("a") as file:
        file.write(f"{paste}\t{TEXT}\n")
    time.sleep(1)
    assert not [c for c in rex.calls(d) if c[:2] == ["rex", "send"]], "sent without a text"
    d.no_keys_during(lambda: d.akai.pad(1), what="the pad's old F9")
    [sent] = until(lambda: [c for c in rex.calls(d) if c[:2] == ["rex", "send"]], shown)
    assert "Use the explain-this skill on this highlighted text" in sent[-1] and TEXT in sent[-1], sent
    assert "${SELECTION}" not in sent[-1] and sent[4] == REX["blocks"]["blocks"][0]["block_id"], sent
    print("ok: a press sent the skill's prompt with the highlighted text to the agent")


if __name__ == "__main__":
    main()

# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 tickets 24 and 173: the real binary's buttons on an agent, and the tmux pop-up switch.
Run: uv run scripts/emulate/check-agent-buttons.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; tmux and the terminal are recorded, never run).
Enter on a tmux agent on 1 Live sends it a saved prompt; Close now closes its window after Enter
was held one second, and not after taps or a short hold; "Close when finished" stays on the row
through other pages, leaves an agent that asks, and closes one that finished. 3 Agents offers the same: a prompt is sent
and the agent closed from there, and the mark is one. With the pop-up off a started agent opens no
terminal; on, session vibe is shown.
"""
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import hold_enter  # noqa: E402

RAM = load_programs()[1]  # Program 1
PAD = {"context": 0, "label": "Bank A Pad 1", "input": "pad", "message": "note", "channel": RAM[0x10] + 1,
       "id": RAM[0x24], "direction": 0, "behavior": "trigger", "keys": None, "octave": None, "tempo": None,
       "arp": None, "action": "prompt:hello:tee:enter", "risky": False, "status": False}
FILES = {"mappings.json": {"version": 11, "vars": [], "mappings": [PAD], "profiles": [], "lock": None,
                           "favourites": [], "sequences": [], "step_sequences": []},
         "agents.json": {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
                         "agent_dir": None, "agents": [{"name": "tee", "launch": "claude", "window": "tee",
                                                        "dir": "/usr", "octave": 1, "host": "tmux"}]}}
WINDOWS = ["tmux", "list-windows", "-t", "=vibe", "-F", "#{window_id}\t#{window_name}"]
PANES = ["tmux", "list-panes", "-t", "@3", "-F", "#{pane_id}"]
ALIVE = PANES[:-1] + ["#{pane_dead}"]
NEW = ["tmux", "new-window", "-t", "=vibe:", "-P", "-F", "#{window_id}", "-n", "tee", "-c", "/usr", "-e",
       "VIBECONSOLE_AGENT=tee", "claude"]
KILL = ["tmux", "kill-window", "-t", "@3"]


def main():
    with Drive(akai=True, files=FILES, size=(160, 45)) as d:
        check(d)


def check(d):
    prompts = d.run.dir / ".config/vibeconsole/prompts"
    prompts.mkdir(exist_ok=True)
    (prompts / "hello").write_text("Say hello\n")
    state = d.run.dir / "run/vibeconsole/agent-tee"
    state.parent.mkdir(parents=True, exist_ok=True)

    def there(yes):
        lines = [(WINDOWS, "@3\ttee"), (PANES, "%5"), (ALIVE, "0")] if yes else [(NEW, "@3")]
        (d.run.dir / "answers.tsv").write_text("".join(f"{json.dumps(c)}\t{s}\n" for c, s in lines))

    def calls(has):
        return [c for c in map(json.loads, d.recorded("tools.log")) if has(c)]

    def kills():
        return len(calls(lambda c: c == KILL))

    def started():
        return len(calls(lambda c: c[:2] == ["tmux", "new-window"] and "tee" in c))

    def pasted():
        return len(calls(lambda c: c[:2] == ["tmux", "paste-buffer"] and "@3" in c))

    def opened():
        return len(calls(lambda c: "attach-session" in c))

    def until(what, seconds=12):
        deadline = time.monotonic() + seconds
        while not what():
            assert time.monotonic() < deadline, "\n".join(d.screen()) + "\n" + d.text_log()
            time.sleep(0.1)

    d.text_log = lambda: "\n".join(l for l in d.recorded("tools.log") if "tmux" in l)

    def row():
        return next((i for i, line in enumerate(d.screen()) if "● tee " in line), None)

    def says(word):
        until(lambda: row() is not None and word in d.screen()[row()])

    def menu():
        d.type("1")
        until(lambda: row() is not None)
        d.pick("● tee")
        d.wait("Close now")

    def hold(seconds):
        hold_enter(d.run.master, seconds)

    def in_agents():
        d.type("3")
        until(lambda: "tee · tmux" in "\n".join(d.screen()))
        d.pick("tee · tmux")
        until(lambda: "Works on tmux" in "\n".join(d.screen()))

    d.wait("RUNNING", 20)
    there(False)
    d.akai.pad(1)
    until(lambda: started() == 1)
    d.wait("sent to tee", 15)
    assert pasted() == 1 and opened() == 0, d.text_log()
    print("ok: pop-up off: the agent started and no terminal opened")

    there(True)
    menu()
    d.pick("Send a prompt")
    mark = d.mark()
    d.pick("hello")
    d.wait("sent to tee", 12, since=mark)
    assert started() == 1 and pasted() == 2, d.text_log()
    print("ok: Send a prompt: hello went to the running agent")

    menu()
    d.pick("Close now")
    d.wait("Hold Enter")
    hold(0.6)
    time.sleep(0.6)
    for _ in range(8):
        d.type("enter")  # tapped, 150 ms and more apart
        time.sleep(0.05)
    time.sleep(0.3)
    assert kills() == 0, d.text_log()
    print("ok: a short hold and taps closed nothing")
    hold(1.5)
    until(lambda: kills() == 1)
    time.sleep(0.5)
    assert "Go to it" not in "\n".join(d.screen()), "the held Enter opened the menu again"
    print("ok: held one second: its window is closed")

    d.type("1")
    state.write_text("thinking\n")
    says("WORKING")
    menu()
    d.pick("Close when finished")
    until(lambda: "closes when finished" in "\n".join(d.screen()))
    d.type("5")
    state.write_text("needs-input\n")
    time.sleep(2)
    d.type("1")
    says("NEEDS INPUT")
    assert "closes when finished" in "\n".join(d.screen()) and kills() == 1
    print("ok: marked, through another page; an agent that asks stays open")
    state.write_text("thinking\n")
    says("WORKING")
    state.write_text("finished\n")
    until(lambda: kills() == 2)
    until(lambda: "closes when finished" not in "\n".join(d.screen()))
    print("ok: finished: closed, and the mark is gone")

    state.write_text("thinking\n")
    says("WORKING")
    in_agents()
    d.pick("Send a prompt")
    mark = d.mark()
    d.pick("hello")
    d.wait("sent to tee", 12, since=mark)
    assert started() == 1 and pasted() == 3, d.text_log()
    print("ok: 3 Agents: Send a prompt: hello went to the running agent")
    in_agents()
    d.pick("Close when finished")
    until(lambda: "closes when finished" in "\n".join(d.screen()))
    d.type("1")
    until(lambda: "closes when finished" in "\n".join(d.screen()))
    menu()
    d.pick("Keep it open")
    until(lambda: "tee stays open" in "\n".join(d.screen()))
    d.type("3")
    until(lambda: "tee · tmux" in "\n".join(d.screen()))
    assert "closes when finished" not in "\n".join(d.screen())
    print("ok: marked in 3 Agents, shown on 1 Live, undone there")
    in_agents()
    d.pick("Close now")
    d.wait("Hold Enter")
    hold(0.6)
    time.sleep(1)
    assert kills() == 2, d.text_log()
    hold(1.5)
    until(lambda: kills() == 3)
    until(lambda: "Closed tee" in "\n".join(d.screen()))
    assert "interrupted" not in "\n".join(d.screen())
    print("ok: 3 Agents: a short hold closed nothing; held one second: its window is closed")

    d.type("3")
    d.pick("tmux and Rex agents pop up", seconds=15)
    d.pick("On")
    until(lambda: "tmux and Rex agents pop up · on" in "\n".join(d.screen()))
    there(False)
    d.akai.pad(1)
    until(lambda: opened() == 1)
    assert started() == 2 and pasted() == 4, d.text_log()
    log = calls(lambda c: "paste-buffer" in c or "attach-session" in c)
    assert "attach-session" in log[-1], "the terminal took the focus before the prompt was in"
    there(True)
    print("ok: pop-up on: the started agent got its prompt, then a terminal shows session vibe")
    time.sleep(5.5)  # one terminal for agents started together
    menu()
    d.pick("Go to it")
    until(lambda: opened() == 2)
    print("ok: pop-up on: Go to shows it too")


if __name__ == "__main__":
    main()

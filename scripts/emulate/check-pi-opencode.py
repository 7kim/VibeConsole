# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 25: the real binary with Pi and OpenCode.
Run: uv run scripts/emulate/check-pi-opencode.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap, a home of its own). 3 Agents installs and removes
the Pi extension and the OpenCode plugin and leaves every other file there as it was. The calls a
real Pi and a real OpenCode made (testdata/pi-session.jsonl, opencode-session.jsonl), run one by one
through `vibeconsole agent-event` and `statusline`, show each state and the numbers on 1 Live. The
plugin itself runs in Node with a stand-in OpenCode.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import BINARY  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
FOLDERS = {"pi": "pi-work", "opencode": "opencode-work"}
WORDS = {"agent_start": "WORKING", "ui_prompt_start": "INPUT", "agent_settled": "FINISHED",
         "session.execution.started": "WORKING", "permission.asked": "INPUT",
         "session.execution.succeeded": "FINISHED"}
THEIRS = {".pi/agent/settings.json": '{ "theme":  "dark" }', ".pi/agent/extensions/mine.ts": "// mine\n",
          ".config/opencode/tui.json": '{"plugin":  ["orca"]}', ".config/opencode/plugins/orca.js": "// Orca's\n"}


def main():
    lights = json.loads((ROOT / "core/defaults/lights.json").read_text())
    lights["other"] = {"on": True, "octave": 2}  # sessions started elsewhere show on 1 Live
    with Drive(akai=True, files={"lights.json": lights}, size=(170, 48)) as d:
        installs(d)
        live(d)
    plugin()


def installs(d):
    home = d.run.dir
    for name, text in THEIRS.items():
        (home / name).parent.mkdir(parents=True, exist_ok=True)
        (home / name).write_text(text)
    d.wait("1 Live", 15)
    for row, up, ours, source in [
            ("OpenCode · CLI", False, ".config/opencode/plugins/vibeconsole/tui.js", "core/agents/opencode.js"),
            ("OpenCode · CLI", True, ".pi/agent/extensions/vibeconsole-pi.ts", "core/agents/pi.ts")]:
        ours = home / ours

        def choose(button, says):
            d.type("3")
            if up:  # Pi's row is the one above ("Pi" is also the end of "Oh My Pi")
                d.pick(row, "up")
                d.type("enter")
            else:
                d.pick(row)
            d.wait("status hooks: ")
            mark = d.mark()
            d.pick(button)
            d.wait(says, since=mark)
            d.type("esc")

        choose("Install (with backup)", "Installed in ")
        assert ours.read_text() == (ROOT / source).read_text()
        choose("Remove", "Removed ")
        assert not ours.exists()
        for name, text in THEIRS.items():
            assert (home / name).read_text() == text, name
        print(f"ok: {ours.name} installed and removed; the other files there are as they were")
    assert not (home / ".config/opencode/plugins/vibeconsole").exists()


def live(d):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("VIBECONSOLE_", "TMUX", "ORCA_"))}
    env |= {"HOME": str(d.run.dir), "XDG_CONFIG_HOME": str(d.run.dir / ".config"),
            "XDG_RUNTIME_DIR": str(d.run.dir / "run")}
    d.type("1")
    for program, folder in FOLDERS.items():
        work = d.run.dir / folder
        work.mkdir()
        transcript = ROOT / "testdata/pi-transcript.jsonl"
        for line in (ROOT / f"testdata/{program}-session.jsonl").read_text().splitlines():
            line = line.replace("/work/app", str(work)).replace("/work/pi-transcript.jsonl", str(transcript))
            call = json.loads(line)
            subprocess.run([BINARY, *call["args"].split()], input=json.dumps(call["input"]), text=True, env=env,
                           check=True, timeout=10)
            word = WORDS.get(call["input"].get("hook_event_name"))
            if word:
                until(d, folder, word)
            # Numbers come once a session is there; the last ones belong to a finished one.
            if word == "FINISHED":
                until(d, folder, " 12% ")
        until(d, folder, None)  # it ended: its row is gone
        print(f"ok: {program}'s recorded session showed each state and its numbers, then left")


PLUGIN = """
import plugin from "PLUGIN_FILE";
const wait = ms => new Promise(r => setTimeout(r, ms));
let shown = "a", listen;
const busy = new Set(), info = { tokens: { input: 1, output: 1, reasoning: 0, cache: { read: 0, write: 0 } }, cost: 0 };
const stop = plugin.setup({
  ui: { router: { current: () => ({ type: "session", sessionID: shown }) } },
  data: {
    listen: f => ((listen = (type, sessionID, more) => f({ details: { type, data: { sessionID, ...more } } })), () => {}),
    location: { default: () => ({ directory: "/w" }), model: { list: () => [] } },
    session: { get: () => info, root: id => id.split("-")[0], family: id => [id], status: id => (busy.has(id) ? "running" : "idle"),
      message: { list: () => [] }, permission: { list: () => [] }, form: { list: () => [] } },
  },
});
busy.add("a"); listen("session.execution.started", "a");
listen("permission.asked", "a-sub", { id: "p" }); listen("session.tool.success", "a");
listen("permission.replied", "a-sub", { requestID: "p" });
listen("session.execution.started", "other");
busy.delete("a"); listen("session.execution.succeeded", "a");
listen("session.tool.success", "a-sub"); listen("session.execution.succeeded", "a-sub");
await wait(1500); shown = "b"; await wait(1800);
busy.add("b"); listen("session.execution.started", "b"); listen("session.execution.failed", "b");
await wait(30); stop(); await wait(600);
"""
SAID = ["a session.execution.started", "a session.execution.started", "a permission.asked", "a permission.replied",
        "a session.execution.succeeded", "a tui.closed", "b session.shown"]


def plugin():
    """The OpenCode plugin alone (Node, a stand-in OpenCode): a subagent's request is the session's,
    another session's and a finished session's subagent say nothing, and closing has the last word."""
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        (folder / "vibeconsole").write_text(  # an agent-event that takes a while to write its report
            f"#!{sys.executable}\nimport json, sys, time\nevent = json.load(sys.stdin)\nif sys.argv[1] == 'agent-event':\n"
            f"    time.sleep(0.05)\n    print(event['session_id'], event['hook_event_name'], file=open('{folder}/said', 'a'))\n")
        (folder / "vibeconsole").chmod(0o755)
        (folder / "plugin.mjs").write_text((ROOT / "core/agents/opencode.js").read_text())
        (folder / "run.mjs").write_text(PLUGIN.replace("PLUGIN_FILE", "./plugin.mjs"))
        subprocess.run(["node", folder / "run.mjs"], check=True, timeout=20,
                       env=os.environ | {"PATH": f"{folder}:{os.environ['PATH']}"})
        said = (folder / "said").read_text().splitlines()
    assert said[:len(SAID)] == SAID and said[-1] == "b tui.closed", said
    print("ok: the plugin reports only the session shown, and nothing after it closed")


def until(d, folder, says):
    deadline = time.monotonic() + 12
    while True:
        row = " ".join(line for line in d.screen() if folder in line)
        if (says in row) if says else not row:
            return
        assert time.monotonic() < deadline, f"{folder}: no {says!r}:\n" + "\n".join(d.screen())
        time.sleep(0.1)


main()

# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 developer tests 152 and 316 with a real Codex (real_codex.py: the real binary, not
--emulated, isolated; stop the login service first and start it again after).
Run: uv run scripts/emulate/check-app-server-real-codex.py 152|316

152: two app-server agents, cxa and cxb, one pad each; cxa's real Codex starts 5 s late. Pads 1
and 2 are pressed 50 ms apart; prints when each agent's Codex was launched and its turn sent.
Passes only if cxb's turn goes before cxa's start ends (on 15 Dec it didn't: one action worker).

316: one agent asked to use request_user_input, with default_mode_request_user_input on. Waits
for Live's "waiting: item/tool/requestUserInput", quits, and checks the next start says
"…: VibeConsole answered cancel at stop". On 15 Dec (Codex 0.177.4) Codex used
request_user_input_async instead (Default mode never blocks; only Plan mode does, which
VibeConsole's turn/start never asks for), so no request was open: the script says so and fails.
"""
import json
from pathlib import Path
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import akai  # noqa: E402
import real_codex  # noqa: E402

RAM = akai.load_programs()[0]


def agent(name, octave, root):
    work = root / f"work-{name}"
    work.mkdir()
    return {"name": name, "launch": "codex", "window": name, "dir": str(work), "octave": octave, "host": "app-server"}


def pad(k, prompt, name):
    m = real_codex.pad(RAM, k)
    m["action"] = f"prompt:{prompt}:{name}:enter"
    return m


def check_152(root):
    agents = [agent("cxa", 1, root), agent("cxb", 2, root)]
    maps = [pad(0, "hi", "cxa"), pad(1, "hi", "cxb")]
    r = real_codex.Real(root / "home", agents, maps, {"hi": "Reply with the single word: ready. Do nothing else.\n"},
                        flag=False, slow="cxa")
    seen = {}
    try:
        r.connect()
        time.sleep(1)
        t0 = time.time()
        r.midi.pad(1, velocity=60)
        time.sleep(0.05)
        r.midi.pad(2, velocity=60)
        end = time.monotonic() + 90
        while len(seen) < 2 and time.monotonic() < end:
            text = r.flat()
            for name in ("cxa", "cxb"):
                if name not in seen and f"Prompt hi sent to {name} as a turn" in text:
                    seen[name] = time.time() - t0
            time.sleep(0.02)
    finally:
        r.close()
    launched = [round(float(l.split()[0]) - t0, 2) for l in (r.dir / "codex-calls.log").read_text().splitlines()]
    print("turn sent, s after pad 1:", {k: round(v, 2) for k, v in seen.items()})
    print("Codex launched, s after pad 1 (cxa, cxb):", launched)
    assert len(seen) == 2, seen
    assert seen["cxb"] < 4, f"cxb waited on cxa's slow start: its turn went at {seen['cxb']:.2f} s"
    print("ok: cxb's turn didn't wait on cxa's slow start")


def check_316(root):
    agents = [agent("cxa", 1, root)]
    ask = ("Use the request_user_input tool right now to ask me exactly one question, \"Red or blue?\", with the "
           "options Red and Blue. Do nothing else before I answer: no commands, no files.\n")
    home = root / "home"
    started = time.time()
    r = real_codex.Real(home, agents, [pad(0, "ask", "cxa")], {"ask": ask})
    try:
        r.connect()
        mark = len(r.data)
        r.midi.pad(1, velocity=60)
        try:
            r.wait("waiting: item/tool/requestUserInput", 90, since=mark)
        except AssertionError:
            logs = sorted((p for p in (Path.home() / ".codex/sessions").rglob("rollout-*.jsonl")
                           if p.stat().st_mtime > started), key=lambda p: p.stat().st_mtime)
            tools = [json.loads(l)["payload"].get("name") for p in logs[-1:] for l in p.read_text().splitlines()
                     if '"function_call"' in l]
            raise SystemExit(f"no request opened: Codex's tool calls this turn: {tools} (Default mode: async, never "
                             "blocking; only Plan mode blocks)")
        print("Live:", next(" ".join(l.split()) for l in r.screen() if "waiting:" in l))
    finally:
        r.close()
    r = real_codex.Real(home, agents, [pad(0, "ask", "cxa")], {"ask": ask})
    try:
        r.wait("| RUNNING |", 20)
        r.wait("item/tool/requestUserInput: VibeConsole answered cancel at stop", 10)
        print("ok: next start: item/tool/requestUserInput: VibeConsole answered cancel at stop")
    finally:
        r.close()


if __name__ == "__main__":
    which = sys.argv[1:] or ["152"]
    with tempfile.TemporaryDirectory(prefix="vc-real-") as folder:
        {"152": check_152, "316": check_316}[which[0]](Path(folder))

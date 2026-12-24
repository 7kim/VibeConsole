# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 121: the real binary with the Akai emulator renames a prompt that two presets use.
Run: uv run scripts/emulate/check-rename-prompt-presets.py

Checks: the question lists the presets that use the prompt and the one that can't be read; Cancel
changes nothing; Rename updates the config, a whole-setup preset and a one-program preset, and
leaves the others' bytes; Undo takes all of it back and Undo again makes it once more (ticket
130), and says so on screen while the Akai runs; a renamed preset loads. Emulated and isolated (drive.py).
"""
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import mapping, saved_mappings  # noqa: E402


def main():
    ram = load_programs()[1]  # the program the Akai emulator selects
    pad = lambda action, keys=None: mapping(0, "Bank A Pad 1", "note", ram[0x10] + 1, ram[0x24], keys,
                                            "trigger", action)
    with Drive(akai=True, mappings=[pad("prompt:review:claude:paste")]) as d:
        d.wait("Pads fire on their next press", 15)
        folder = d.run.dir / ".config/vibeconsole"
        presets, prompts = folder / "presets", folder / "prompts"
        presets.mkdir(exist_ok=True)
        prompts.mkdir(exist_ok=True)
        (prompts / "review").write_text("Review it.\n")

        def save(kind, name):
            d.type("2")
            d.pick("Presets")
            d.pick(kind)
            d.wait("Preset name")
            d.type(*name, "enter")
            time.sleep(0.5)
            d.type("esc")

        save("Save Program Preset", "Live")
        save("Save All Programs Preset", "Stream")
        (presets / "Broken.preset").write_text("not a preset\n")
        read = lambda: {f.name: f.read_bytes() for f in presets.iterdir()} | {
            "config": (folder / "mappings.json").read_bytes()}
        before = read()
        assert set(before) == {"Live.program-preset", "Stream.preset", "Broken.preset", "config"}, set(before)
        assert b"prompt:review:" in before["Live.program-preset"] and b"prompt:review:" in before["Stream.preset"]

        def rename(answer):
            d.type("4")
            d.pick("review")
            d.pick("Rename")
            d.wait("New name")
            d.type("2", "enter")
            d.wait("Rename prompt review to review2?")
            for line in ("preset Live", "preset Stream", "preset Broken: unreadable"):
                d.wait(line)
            d.pick(answer)
            time.sleep(0.5)

        rename("Cancel")
        assert read() == before and (prompts / "review").exists(), "Cancel changed something"
        print("ok: the question lists the presets; Cancel changes nothing")
        d.type("esc")
        rename("Rename")
        after = read()
        for name in ("Live.program-preset", "Stream.preset"):
            assert after[name] == before[name].replace(b"prompt:review:", b"prompt:review2:"), name
        # The run's own config was written by this script, so its first save also adds defaults.
        old, new = (saved_mappings(c["config"]) for c in (before, after))
        assert [m["action"] for m in new] == ["prompt:review2:claude:paste"], new
        assert {k: v for k, v in old[0].items() if k != "context"} | {"action": 0} == {k: new[0][k] for k in old[0] if k != "context"} | {"action": 0}, (old, new)
        assert after["Broken.preset"] == before["Broken.preset"]
        assert (prompts / "review2").exists() and not (prompts / "review").exists()
        print("ok: the config and both presets name review2, nothing else changed")

        def undo():
            d.type("2")
            since = d.mark()
            d.pick("Undo last change")
            d.wait("they are: Broken", since=since)  # it wraps
            d.pick("Back")
            time.sleep(1)
            assert any(r.startswith("Undone: ") for r in d.screen()), "\n".join(d.screen())
            names = [p for p in ("review", "review2") if (prompts / p).exists()]
            return read(), names

        undone, names = undo()
        assert names == ["review"], names
        for name in ("Live.program-preset", "Stream.preset", "Broken.preset"):
            assert undone[name] == before[name], name
        actions = lambda c: [m["action"] for m in saved_mappings(c["config"])]
        assert actions(undone) == actions(before), undone["config"]
        redone, names = undo()
        assert (redone, names) == (after, ["review2"]), names
        print("ok: Undo takes the whole rename back; Undo again makes it once more")
        d.type("2")
        d.pick("Presets")
        d.pick("Stream.preset")
        d.pick("Load it")
        d.wait("Loaded Stream preset successfully")
        print("ok: the renamed preset loads")


if __name__ == "__main__":
    main()

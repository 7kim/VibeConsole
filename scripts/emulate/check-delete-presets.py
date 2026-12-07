# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v7.9 ticket 105: the real binary (no controller, isolated by drive.py) deletes a saved
sequence, a sound combo and a prompt with saved presets beside the config. Run:
uv run scripts/emulate/check-delete-presets.py

Checks: each delete's question lists the presets whose mappings or app profiles use it, and
Broken as unreadable, under "Presets aren't changed"; a preset whose only use of the prompt is
a step of its own saved sequence isn't listed; every preset file is unchanged afterwards.

Ticket 182: the config and presets are built here, each preset the smallest VibeConsole
accepts: only mappings.json (a missing file loads as the defaults), with all eight of its keys;
Calls also needs devices.json for its sound combo: the shipped one (every key is required)
with the combo. Short leaves one mappings.json key out and is refused (listed unreadable),
never guessed.
"""
from pathlib import Path
import json
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import ROOT, mapping  # noqa: E402


def part(mappings=(), profiles=(), sequences=()):
    """mappings.json with every key it needs (a missing one is refused, naming it)."""
    return {"version": 11, "vars": [], "mappings": list(mappings), "profiles": list(profiles), "lock": None,
            "favourites": [], "sequences": [{"name": n, "sequence": s} for n, s in sequences],
            "step_sequences": []}


COMBO = {"name": "headset", "speaker": {"name": "alsa_output.x", "label": "alsa_output.x"},
         "mic": {"name": "alsa_input.x", "label": "alsa_input.x"}, "mode": None}


def preset(mappings_json, devices=None):
    """The smallest preset: its mappings.json (and devices.json, when given); the other files
    load as the defaults."""
    files = {"mappings.json": mappings_json} | ({"devices.json": devices} if devices else {})
    return json.dumps({"version": 1, "files": files})


def presets_to_write():
    pad = lambda note, action: mapping(0, f"Bank A Pad {note - 35}", "note", 10, note, None, "trigger", action)
    notes = [("notes", "prompts:prompt:plan:claude:paste")]
    short = part([pad(38, "saved-sequence:notes")], sequences=notes)
    del short["step_sequences"]
    return {
        # Stream runs notes from a pad (saved with notes, as the app saves a preset).
        "Stream.preset": preset(part([pad(36, "saved-sequence:notes")], sequences=notes)),
        # Calls plays headset from an app profile's override.
        "Calls.preset": preset(part(profiles=[{"name": "Meet", "apps": ["meet.desktop"],
                                               "mappings": [pad(37, "sound-combo:headset")]}]),
                               json.loads((ROOT / "core/defaults/devices.json").read_text()) | {"sound_combos": [COMBO]}),
        # Steps sends review only from a step of its own saved sequence, which never loads.
        "Steps.preset": preset(part(sequences=[("own", "prompts:prompt:review:claude:paste")])),
        "Short.preset": preset(short),
        "Broken.preset": "not a preset\n",
    }


def main():
    main_config = part(sequences=[("notes", "prompts:prompt:plan:claude:paste")])
    with Drive(files={"mappings.json": main_config}, devices={"sound_combos": [COMBO]}) as d:
        config = d.run.dir / ".config/vibeconsole"
        presets = config / "presets"
        presets.mkdir()
        for name, text in presets_to_write().items():
            (presets / name).write_text(text)
        (config / "prompts").mkdir(exist_ok=True)
        (config / "prompts/review").write_text("Review it.\n")
        before = {p.name: p.read_bytes() for p in presets.iterdir()}
        d.wait("Live", 15)

        def asked(title, *shown, absent=()):
            mark = d.mark()
            d.pick("Delete")
            d.wait(title, since=mark)
            time.sleep(0.3)
            # The question sits in the right-hand pane: its rows, joined, as one text.
            pane = [row.split("││")[-1].rstrip("│ ") for row in d.screen() if "││" in row]
            screen = " ".join(" ".join(pane).split())
            for text in shown:
                assert text in screen, f"{text!r} not shown:\n" + "\n".join(d.screen())
            for text in absent:
                assert text not in screen, f"{text!r} shown:\n" + "\n".join(d.screen())
            d.pick("Delete")

        broken = "preset Broken: unreadable"
        d.type("4")
        d.pick("notes")
        asked("Delete sequence notes?", "Presets aren't changed: their controls report a missing sequence once loaded.",
              "preset Stream: Program 1 Note ch10 #36", broken, "preset Short: unreadable", absent=["preset Calls"])
        print("ok: deleting sequence notes lists Stream (only its mappings.json) and Broken, not Calls")
        print("ok: Short, its mappings.json without step_sequences, is refused: listed unreadable")
        d.type("8")
        d.pick("Sound combos")
        d.pick("headset")
        asked("Delete sound combo headset?", "Presets aren't changed: their controls report a missing sound combo once "
              "loaded.", "preset Calls: profile Meet: Program 1 Note ch10 #37", broken, absent=["preset Stream"])
        print("ok: deleting sound combo headset lists Calls (its app profile) and Broken, not Stream")
        d.pick("Back")  # the combos list stays open after a delete
        d.type("4")
        d.pick("review")
        asked("Delete prompt review?", absent=["preset Steps"])
        print("ok: deleting prompt review doesn't list Steps (its own sequence never loads)")
        deadline = time.monotonic() + 5
        while (config / "prompts/review").exists():
            assert time.monotonic() < deadline, "review not deleted"
            time.sleep(0.05)
        saved = json.loads((config / "mappings.json").read_text())
        assert saved["sequences"] == [], saved["sequences"]
        after = {p.name: p.read_bytes() for p in presets.iterdir()}
        assert after == before, "a preset file changed"
        print("ok: all three deletes went through; no preset file changed")


if __name__ == "__main__":
    main()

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
"""
from pathlib import Path
import json
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402

FIXTURES = Path(__file__).resolve().parent / "fixtures/delete-presets"


def main():
    files = {name: json.loads((FIXTURES / name).read_text()) for name in ["mappings.json", "devices.json"]}
    with Drive(files=files) as d:
        config = d.run.dir / ".config/vibeconsole"
        presets = config / "presets"
        presets.mkdir()
        for preset in (FIXTURES / "presets").iterdir():
            (presets / preset.name).write_bytes(preset.read_bytes())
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
              "preset Stream: Program 1 Note ch10 #36", broken, absent=["preset Calls"])
        print("ok: deleting sequence notes lists Stream and Broken, not Calls")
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

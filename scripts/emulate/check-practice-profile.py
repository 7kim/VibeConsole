# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 133: the real binary with the emulated Akai: → in /practice picks an app profile, a pad
is listed as that profile answers it, nothing is sent, and after Esc the pad sends the saved key.
Run: uv run scripts/emulate/check-practice-profile.py
"""
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from akai import load_programs  # noqa: E402
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402


def main():
    ram = load_programs()[1]  # the program the Akai emulator selects
    pad = lambda key: mapping(0, "Bank A Pad 1", "note", ram[0x10] + 1, ram[0x24], key)
    browser = {"name": "Browser", "apps": ["browser.desktop"], "mappings": [pad("F2")]}
    saved = {"version": 1, "vars": [], "profiles": [browser], "lock": None, "favourites": [], "sequences": [],
             "mappings": [pad("F1")]}
    with Drive(akai=True, files={"mappings.json": saved}) as d:
        d.wait("Pads fire on their next press", 15)
        config = d.run.dir / ".config/vibeconsole"
        files = lambda: {p.name: p.read_bytes() for p in config.glob("*.json")}
        d.type("/practice", "enter")
        d.pick("/practice")
        d.wait("Profile: Default, the one in use")
        before = files()

        def practise():
            d.type("right", "right")
            d.wait("Profile: Browser, only here")
            d.akai.pad(1)
            d.wait("profile Browser · F2")
            mark = d.mark()
            d.type("left")
            d.wait("Profile: Default, only here", since=mark)
            d.akai.pad(1)
            d.wait("Program 1 · F1")

        d.no_keys_during(practise, what="Practice")
        d.type("right")
        d.type("esc")
        deadline = time.monotonic() + 5
        while "only here" in "\n".join(d.screen()):  # the page has closed
            assert time.monotonic() < deadline, "\n".join(d.screen())
            time.sleep(0.05)
        assert files() == before, "a config file changed"
        print("ok: Practice listed the pad under Browser, then Default; no key sent, no file changed")
        sent = d.keys_during(lambda: (d.akai.pad(1), d.wait_recorded("key KEY_F1 up")))
        assert sent == ["key KEY_F1 down", "key KEY_F1 up"], sent
        print("ok: back in the run, the pad sends the saved F1")


if __name__ == "__main__":
    main()

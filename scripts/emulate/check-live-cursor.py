# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 194: in the real binary the cursor on 1 Live stays on its agent when the order changes,
also while another tab (v9 ticket 202) or Find (v9 ticket 203) is open.
Run: uv run scripts/emulate/check-live-cursor.py (VIBECONSOLE_BINARY=… for the installed build)

Checks, in drive.py's sandbox (--emulated, bwrap; herdr and tmux are recorded, never run): on 1 Live's table, its
gallery and in z Focus an agent's state file changes, the agent under the cursor moves, and Enter offers that agent.
"""
from pathlib import Path
import re
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402

AGENTS = [{"name": n, "launch": "claude", "window": n, "dir": "/usr", "octave": o, "host": "herdr"}
          for n, o in (("alpha", 1), ("bravo", 2), ("carol", 3))]
FILES = {"agents.json": {"version": 3, "default_agent": "Claude Code", "agent_model": "", "agent_installer": "auto",
                         "agent_dir": None, "agents": AGENTS}}


def say(d, **states):
    folder = d.run.dir / "run/vibeconsole"
    folder.mkdir(parents=True, exist_ok=True)
    for name, state in states.items():
        (folder / f"agent-{name}").write_text(state + "\n")


def order(d, *names, on=None):
    """Waits until the agents are listed in this order, with the cursor on `on`."""
    deadline = time.monotonic() + 10
    while True:
        rows = d.screen()  # a table row "● name", or a gallery card "┌─ name ─", chosen "╔═ > name ═"
        at = {n: next((i for i, row in enumerate(rows) if re.search(f"(●|┌─|╔═ >) {n} ", row)), None) for n in names}
        listed = None not in at.values() and list(at.values()) == sorted(at.values())
        if listed and (on is None or re.search(f"(> ●|╔═ >) {on} ", rows[at[on]])):
            return
        assert time.monotonic() < deadline, f"{names}, cursor on {on}:\n" + "\n".join(rows)
        time.sleep(0.05)


def found(d, name):
    """The line of Find's match for 1 Live's row `name`."""
    return next((i for i, row in enumerate(d.screen()) if re.search(f"Live › (● )?{name}", row)), -1)


def chosen(d, name):
    deadline = time.monotonic() + 5
    while not re.search(f"> Live › (● )?{name}", "\n".join(d.screen())):
        assert time.monotonic() < deadline, f"{name} isn't chosen:\n" + "\n".join(d.screen())
        time.sleep(0.05)


def offers(d, name):
    mark = d.mark()
    d.type("enter")
    d.wait("Go to it", 8, since=mark)
    text = "\n".join(d.screen())
    assert f"{name} · " in text, text
    d.type("esc")


def main():
    with Drive(akai=True, files=FILES, size=(160, 45)) as d:
        d.wait("RUNNING", 20)
        say(d, alpha="needs-input", bravo="thinking", carol="idle")
        order(d, "alpha", "bravo", "carol", on="alpha")
        # No key yet: the cursor is on the most urgent one, whoever that is.
        say(d, alpha="idle", carol="needs-input")
        order(d, "carol", "bravo", on="carol")
        print("ok: before any key the cursor goes to the most urgent agent")
        d.type("down")
        order(d, "carol", "bravo", on="bravo")
        say(d, bravo="needs-input", carol="idle")
        order(d, "bravo", "carol", on="bravo")
        say(d, alpha="needs-input", bravo="idle")
        order(d, "alpha", "bravo", on="bravo")
        offers(d, "bravo")
        order(d, "alpha", "bravo", on="bravo")
        print("ok: 1 Live: bravo moved up, then down, with the cursor on it; Enter offered bravo")
        # v9 ticket 202: the order changes while another tab is open.
        d.type("2")
        d.wait("Learn controls")
        # Its count shows each change was read while 1 Live wasn't open.
        for states, count in (({"bravo": "needs-input"}, 2), ({"alpha": "idle"}, 1)):
            mark = d.mark()
            say(d, **states)
            d.wait(f"3 Agents ●{count}", since=mark)
        d.type("1")
        order(d, "bravo", "alpha", on="bravo")
        offers(d, "bravo")
        say(d, alpha="needs-input", bravo="idle")
        order(d, "alpha", "bravo", on="bravo")
        print("ok: another tab and back: bravo had moved up, and the cursor was on it; Enter offered bravo")
        # v9 ticket 203: the order changes while Find is open. alpha asks, bravo is chosen.
        d.type("2")
        d.wait("Learn controls")
        for key in "/live usr":  # their folder: the three agents
            d.type("space" if key == " " else key)
        chosen(d, "alpha")
        d.type("down")
        chosen(d, "bravo")
        say(d, alpha="idle", bravo="needs-input")
        deadline = time.monotonic() + 10
        while not (at := [found(d, n) for n in ("bravo", "alpha")]) == sorted(at):
            assert time.monotonic() < deadline, "\n".join(d.screen())
            time.sleep(0.05)
        chosen(d, "bravo")
        d.type("enter")
        order(d, "bravo", "alpha", on="bravo")
        offers(d, "bravo")
        say(d, alpha="needs-input", bravo="idle")
        order(d, "alpha", "bravo", on="bravo")
        print("ok: Find: bravo moved up while it was chosen, and stayed chosen; Enter put the cursor on bravo")
        mark = d.mark()
        say(d, bravo="needs-input")
        d.wait("3 Agents ●2", since=mark)  # Focus lists it once its state is read
        d.type("z")
        d.wait("Focus · the agents that need you")
        order(d, "alpha", "bravo", on="alpha")
        d.type("down")
        order(d, "alpha", "bravo", on="bravo")
        say(d, alpha="thinking")
        order(d, "bravo", on="bravo")
        offers(d, "bravo")
        print("ok: z Focus: the one above left, the cursor stayed on bravo; Enter offered bravo")
        d.type("esc")
        d.pick("View: [Table]")
        d.wait("[Gallery]")
        for _ in range(2):
            d.type("down")
        order(d, "bravo", "alpha", on="alpha")
        say(d, alpha="needs-input", bravo="idle")
        order(d, "alpha", "bravo", on="alpha")
        offers(d, "alpha")
        print("ok: the gallery: alpha's card moved up with the cursor on it; Enter offered alpha")


if __name__ == "__main__":
    main()

# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 27: the real binary with both emulators (Resume needs the Akai) and a stand-in varlock. Run:
uv run scripts/emulate/check-varlock.py

8 System › Saved passwords adds a password from varlock (its folder, a new PIN, one read to check it);
L1+R1 asks for the PIN and types it; the next press asks varlock again and types. An item varlock has no
value for and an unprotected key type nothing and say why. Then no file of the run, no command line in
tools.log and no screen holds the value. Isolated: drive.py's --emulated, bwrap, recorded keys, an
in-memory store; varlock's and the desktop's answers come from answers.tsv, which is left out of the search.
"""
import importlib.util
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import mapping  # noqa: E402

spec = importlib.util.spec_from_file_location("saved", Path(__file__).with_name("check-saved-password.py"))
saved = importlib.util.module_from_spec(spec)
spec.loader.exec_module(saved)
VALUE, ITEM = "Vault7pass", "LOGIN_PW"


def main():
    rb = mapping(238, "Xbox RB", "button", 1, 5, None, "trigger", "password:login")
    with Drive(akai=True, xbox=True, mappings=[rb]) as d:
        check(d, d.run.dir)


def check(d, run):
    apps, secrets = run / ".local/share/applications", run / "secrets"
    apps.mkdir(parents=True)
    secrets.mkdir()
    (apps / saved.APP).write_text("[Desktop Entry]\nType=Application\nName=AAA Allowed\nExec=true\n")
    d.run.xbox_ready(d.xbox)

    def calls():
        return (run / "tools.log").read_text().splitlines()

    def until(what, true, seconds=15):  # an unoptimized build hashes the PIN for seconds
        deadline = time.monotonic() + seconds
        while not true():
            assert time.monotonic() < deadline, f"{what!r} never came:\n" + "\n".join([*d.screen(), *calls()[-5:]])
            time.sleep(0.05)

    def on_screen(text):
        until(text, lambda: any(text in row for row in d.screen()))

    def varlock_gives(config):
        saved.answers(run, saved.APP)
        call = ["varlock", "load", "--format", "json-full", "--compact", "--filter", ITEM, "--path", f"{secrets}/"]
        with (run / "answers.tsv").open("a") as file:
            file.write(f"{saved.rust(call)}\t{json.dumps({'config': config})}\n")

    def pin():
        for button in saved.PIN:
            d.xbox.tap(button)
            time.sleep(0.08)

    def press():
        since = len(calls())
        d.xbox.press("LB")
        time.sleep(0.15)
        d.xbox.tap("RB")
        time.sleep(0.15)
        d.xbox.release("LB")
        return since

    def said(text, since):
        until(text, lambda: any("Notifications.Notify" in c and text in c for c in calls()[since:]))

    def typed(count):
        until(f"typed {count}", lambda: d.run.recorded().count("saved password typed") == count)

    until("the focused window's question", lambda: "Windows.Focused" in (run / "tools.log").read_text())
    varlock_gives({ITEM: {"value": VALUE, "isSensitive": True}})
    d.type("8")
    d.pick("Saved passwords", seconds=15)
    d.pick("New password from varlock")
    on_screen("Choose your PIN")
    pin()
    on_screen("The same PIN again")
    pin()
    on_screen("The folder with the .env.schema")
    d.type(*str(secrets), "enter")
    on_screen("Its name")
    d.type(*"login", "enter")
    on_screen("Next: the app")
    d.type("enter")
    d.pick("AAA Allowed")
    on_screen("The item's name in varlock")
    d.type(*ITEM, "enter")
    on_screen("login is saved")
    d.type("enter")
    on_screen(f"from varlock: {ITEM}")
    d.type("esc")
    print("ok: added on its page; varlock was asked once to check it")

    asked = lambda: sum(c.startswith('["varlock"') for c in calls())  # noqa: E731
    time.sleep(0.5)
    before = asked()
    since = press()
    said("enter your PIN", since)
    assert asked() == before, "varlock is asked only after the PIN"
    pin()
    typed(1)
    press()
    typed(2)
    assert asked() == before + 2
    print("ok: typed after the PIN, then with one press; varlock was asked at each")

    varlock_gives({})
    said(f"{ITEM} isn't in", press())
    keys = run / ".config/varlock/local-encrypt/keys"
    keys.mkdir(parents=True)
    (keys / "varlock-default.json").write_text('{"keyId": "varlock-default", "privateKey": "x"}')
    before = asked()
    said("isn't protected", press())
    assert asked() == before and d.run.recorded().count("saved password typed") == 2
    print("ok: a missing item and an unprotected key type nothing and say why")

    texts = {str(p): p.read_text(errors="replace") for p in run.rglob("*") if p.is_file() and p.name != "answers.tsv"}
    texts["screens"] = d.run.data.decode(errors="replace")
    for where, text in texts.items():
        assert "Vault7" not in text, f"the value is in {where}"
    print(f"ok: {len(texts)} files, command lines and screens don't hold the value")


if __name__ == "__main__":
    main()

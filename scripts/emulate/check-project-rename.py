# /// script
# requires-python = ">=3.12"
# dependencies = ["pyte"]
# ///
"""v9 ticket 155: the real binary (no controller, isolated by drive.py) renames a project and takes
it back. Run: uv run scripts/emulate/check-project-rename.py

Checks: Rename, Undo, Undo again and a jump in History change the config, the preset that uses the
project and the current project together, and leave a preset that can't be read; with a read-only
folder nothing changes; a history step from before the ticket still loads. A prompt restored from
Done is in its project again; one whose project is gone is restored without it, and says so; with a
read-only config folder it stays in Done.
"""
import json
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from drive import Drive  # noqa: E402
from run import ROOT, mapping  # noqa: E402


def main():
    projects = [{"name": n, "folder": f, "light": None, "colour": None} for n, f in (("site", "/usr"), ("api", "/etc"))]
    agents = json.loads((ROOT / "core/defaults/agents.json").read_text()) | {"projects": projects}
    pad = mapping(0, "Bank A Pad 1", "note", 10, 36, None, "trigger", "project:site")
    with Drive(mappings=[pad], files={"agents.json": agents}, size=(150, 45)) as d:
        d.wait("Live", 15)
        folder = d.run.dir / ".config/vibeconsole"
        presets, prompts = folder / "presets", folder / "prompts"
        for made in (presets, prompts / "done/notes"):
            made.mkdir(parents=True, exist_ok=True)

        def files():
            left = lambda f: f.is_file() and "history" not in f.parts and f.name != "mappings.tsv"
            return {str(f.relative_to(folder)): f.read_bytes() for f in folder.rglob("*") if left(f)}

        def rename(old, more, says=None):
            d.type("3")
            d.pick("Projects (2)")
            d.pick(old)
            d.pick("Rename")
            d.wait("Project name")
            since = d.mark()
            d.type(more, "enter")
            if says:
                d.wait(says, since=since)
                d.type("enter")
            time.sleep(0.5)
            d.type("esc", "esc")

        def undo(says):
            d.type("2")
            since = d.mark()
            d.pick("Undo last change")
            d.wait(says, since=since)
            time.sleep(0.5)
            if says.startswith("they are"):
                d.pick("Back")
                time.sleep(0.5)

        def refused(readonly, act):
            before = files()
            readonly.chmod(0o555)
            try:
                act()
            finally:
                readonly.chmod(0o755)
            assert files() == before, f"{readonly.name} read-only: a file changed"

        rename("api", "2")  # the first save also writes today's format
        d.type("2")
        d.pick("Presets")
        d.pick("Save All Programs Preset")
        d.wait("Preset name")
        d.type("Stream", "enter")
        time.sleep(0.5)
        d.type("esc")
        (presets / "Broken.preset").write_text("not a preset\n")
        (folder / "current-project").write_text("site\n")
        before = files()
        for readonly in (folder, presets):
            refused(readonly, lambda: rename("site", "2", "Not saved: file I/O"))
        rename("site", "2", "can't be changed and keep site: Broken")
        after = files()
        changed = {name for name in after if after[name] != before.get(name)}
        assert {"agents.json", "mappings.json", "presets/Stream.preset", "current-project"} == changed, changed
        assert after["current-project"] == b"site2\n" and b"project:site2" in after["presets/Stream.preset"]
        print("ok: a rename changes the config, the preset and the current project; read-only, nothing")
        for readonly in (folder, presets):
            refused(readonly, lambda: undo("saved config unchanged"))
        undo("they are: Broken")
        assert files() == before, "Undo"
        undo("they are: Broken")
        assert files() == after, "Undo again"
        print("ok: Undo takes all of it back, Undo again makes it once more; read-only, nothing")

        def history(row):
            d.type("2")
            d.pick("History")
            d.wait("your last 10 saves")
            d.type(*["down"] * row, "enter")
            d.wait("they are: Broken")
            d.pick("Back")
            time.sleep(0.5)

        rename("api2", "3", "keep api2: Broken")
        history(1)  # before the newest rename of site
        assert files() == before, "History"
        undo("they are: Broken")
        now = files()
        assert now["current-project"] == b"site2\n" and now["presets/Stream.preset"] == after["presets/Stream.preset"]
        print("ok: a jump in History takes back every rename on its way, and Undo makes them again")
        undo("they are: Broken")
        rename("site", "2", "can't be changed and keep site: Broken")
        step = max((folder / "history").glob("*.json"))
        old = json.loads(step.read_text())
        assert (old["version"], old.pop("renamed_projects"), old.pop("projects")) == (3, [["site", "site2"]], ["site2", "api2"]), old
        step.write_text(json.dumps(old | {"version": 1}))
        undo("Undone")
        now = files()
        assert now["agents.json"] == before["agents.json"] and now["current-project"] == b"site2\n"
        print("ok: a history step from before the ticket still undoes the config")

        def done(name, project):
            (prompts / "done" / name).write_text("Do it.\n")
            (prompts / "done/notes" / name).write_text(
                f"Prompt: {name}\n{project}Sent to: claude\nSent at: now\nSession: s\n\nResult (yours to write):\nProject: site\n")

        done("plan", "Project: site\n")
        done("lost", "Project: gone\n")
        done("free", "")

        def restore(name, says=None):
            d.type("4")
            d.pick(name, seconds=10)
            since = d.mark()
            d.pick("Restore")
            if says:
                d.wait(says, since=since)
                d.type("enter")
            time.sleep(0.5)

        of = lambda name: json.loads((folder / "mappings.json").read_text())["prompt_projects"].get(name)
        refused(folder, lambda: restore("plan", "Not saved: file I/O"))
        restore("plan")
        restore("lost", "project gone isn't in the Projects list")
        restore("free")
        for name, project in (("plan", "site"), ("lost", None), ("free", None)):
            assert (prompts / name).read_text() == "Do it.\n" and not (prompts / "done" / name).exists(), name
            assert of(name) == project, (name, of(name))
        print("ok: a restored prompt has its project; a gone one is named; read-only, it stays in Done")


if __name__ == "__main__":
    main()

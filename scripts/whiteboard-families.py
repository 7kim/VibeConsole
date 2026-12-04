#!/usr/bin/env python3
"""Keep Whiteboard's action families board on docs/mind-map.md (v7.9 ticket 157).

    python3 scripts/whiteboard-families.py check|sync [--map FILE] [--session ID]
        [--rename "OLD › PATH" "NEW LABEL"]...

The board's generated part is the tree of solid edges from its "root" node: families, then
their options, as deep as the map goes. `check` compares it with the map's Action families
branch; `sync` inserts what the map has and removes what it lost. Nodes on dashed edges
(counts, details, gaps, cross-links) are hand-written and never touched; a generated node
with dashed edges on it is reported and kept, never removed. A rename named with --rename
(the old node's path as reported, then its new label; ticket 162) relabels that node in
place, so it keeps its key, its hand-written nodes and its dashed edges; renames are never
guessed, and a named one whose old node isn't on the board is reported. Talks to Whiteboard only
through `whiteboard api` (set DEV_REVIEW_SERVER_DIR for a headless server). Exit 1 when
the board and the map still differ."""
import argparse
import importlib.util
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BOARD = "26303086-91f4-4c88-b2e8-de6e31b0391b"  # "VibeConsole action families — v7.9"

spec = importlib.util.spec_from_file_location("page", ROOT / "scripts/build-mind-map-page.py")
page = importlib.util.module_from_spec(spec)
spec.loader.exec_module(page)


def api(tool, args):
    run = subprocess.run(["whiteboard", "api", tool, "-"], input=json.dumps(args),
                         capture_output=True, text=True)
    if run.returncode:
        sys.exit(f"whiteboard api {tool}: {run.stderr.strip() or run.stdout.strip()}")
    return json.loads(run.stdout)


def diagram(session):
    """The board's one flow diagram, in full."""
    outline = api("session_get", {"sessionId": session, "format": "json"})
    found = [v["id"] for k, v in outline.items() if k.isdigit() and v["type"] == "flow_diagram"]
    if len(found) != 1:
        sys.exit(f"board {session}: expected one flow diagram, found {len(found)}")
    return api("session_get", {"sessionId": session, "targetId": found[0], "format": "json"})


class Board:
    def __init__(self, d):
        self.id = d["id"]
        self.nodes = {n["key"]: n for n in d["nodes"]}
        self.solid = [e for e in d["edges"] if e.get("style", "solid") == "solid"]
        self.dashed = {k for e in d["edges"] if e.get("style") == "dashed"
                       for k in (e["from"], e["to"])}

    def kids(self, key):
        return [e["to"] for e in self.solid if e["from"] == key]

    def siblings(self, key):
        """Label → the keys of the solid children with that label (a label can repeat)."""
        out = {}
        for k in self.kids(key):
            out.setdefault(self.nodes[k]["label"], []).append(k)
        return out


def differences(want, board, key="root", path=()):
    """Lines naming each node the map has and the board lacks, or the other way."""
    have = board.siblings(key)
    out = []
    for label, children in want:
        if have.get(label):
            out += differences(children, board, have[label].pop(0), path + (label,))
        else:
            out.append(f"missing: {' › '.join(path + (label,))}")
    out += [f"not in the map: {' › '.join(path + (label,))}"
            for label, keys in have.items() for _ in keys]
    return out


def sync(want, board, edit, renames, key="root", path=()):
    """`renames`: old path → new label; each one applied is taken out of it."""
    have = board.siblings(key)
    for label, children in want:
        old = next((o for o, new in renames.items()
                    if new == label and o[:-1] == path and have.get(o[-1])), None)
        if not have.get(label) and old:
            moved = have[old[-1]].pop(0)
            edit({"type": "update", "targetId": board.nodes[moved]["id"],
                  "changes": {"label": label}})
            board.nodes[moved]["label"] = label
            have[label] = [moved]
            del renames[old]
        if not have.get(label):
            new = next(f"m{i}" for i in range(1, 10**6) if f"m{i}" not in board.nodes)
            board.nodes[new] = {"label": label}  # reserve the key for this run
            edit({"type": "insert", "parentId": board.id, "content": {
                "type": "flow_node", "key": new, "label": label, "link": {"from": key}}})
            have[label] = [new]
            board.solid.append({"from": key, "to": new})
        sync(children, board, edit, renames, have[label].pop(0), path + (label,))
    for label, keys in have.items():
        for gone in keys:
            remove(board, edit, gone, path + (label,))


def find(board, path):
    """The key of the generated node at `path` (labels from the root), or None."""
    key = "root"
    for label in path:
        key = next(iter(board.siblings(key).get(label, [])), None)
        if key is None:
            return None
    return key


def unapplied(board, renames):
    """(notes, problems) for the named renames this run didn't apply. Old node gone and new
    label there (an earlier run did it): a note. Otherwise a problem (exit 1)."""
    notes, problems = [], []
    for old, new in renames.items():
        line = f"rename {' › '.join(old)} → {new}"
        if find(board, old) is not None:
            problems.append(f"{line}: the map has no {new} there; nothing changed")
        elif find(board, old[:-1] + (new,)) is not None:
            notes.append(f"{line}: {old[-1]} isn't on the board and {new} already is; nothing changed")
        else:
            problems.append(f"{line}: not on the board; nothing changed")
    return notes, problems


def remove(board, edit, key, path):
    """Remove a generated node and its solid subtree, unless hand-written nodes hang on it."""
    for kid in board.kids(key):
        remove(board, edit, kid, path + (board.nodes[kid]["label"],))
    if key in board.dashed or board.kids(key):
        print(f"kept {' › '.join(path)}: hand-written nodes hang on it; move them, then sync again")
        return
    edit({"type": "remove", "targetId": board.nodes[key]["id"]})
    board.solid = [e for e in board.solid if key not in (e["from"], e["to"])]


def main():
    args = argparse.ArgumentParser()
    args.add_argument("mode", choices=["check", "sync"])
    args.add_argument("--map", default=ROOT / "docs/mind-map.md", type=Path)
    args.add_argument("--session", default=BOARD)
    args.add_argument("--rename", nargs=2, action="append", default=[],
                      metavar=("OLD", "NEW"), help="old node path (A › B), its new label")
    args = args.parse_args()
    renames = {tuple(old.split(" › ")): new for old, new in args.rename}
    want = page.branch(page.tree(args.map.read_text()), "Action families")[1]
    board = Board(diagram(args.session))
    if args.mode == "sync" and differences(want, board):
        act = api("session_activity_begin", {"sessionId": args.session, "focus": {
            "description": f"Families and options from {args.map.name}"}})["activityId"]
        try:
            sync(want, board, lambda e: api("session_edit", {
                "sessionId": args.session, "activityId": act, "edit": e}), renames)
        finally:
            api("session_activity_end", {"sessionId": args.session, "activityId": act})
        board = Board(diagram(args.session))
    left = differences(want, board)
    if args.mode == "sync":
        notes, problems = unapplied(board, renames)
        print("\n".join(notes), end="\n" if notes else "")
        left += problems
    print("\n".join(left) or "the board's families and options equal the map")
    sys.exit(1 if left else 0)


if __name__ == "__main__":
    main()

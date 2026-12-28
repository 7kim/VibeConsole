#!/usr/bin/env python3
"""v9 ticket 42: the built spec names every tab, tab row and action family, and lists every
finished ticket on exactly one `Tickets:` line.

Usage: python3 scripts/check-built-spec.py [--spec FILE] [--map FILE]   (from the repo root;
exit 1 with each finding named). `mise run check` runs it.

- The app's lists come from docs/mind-map.md, which `mind_map_matches_the_terminals_lists` keeps
  equal to the code: the tabs and their rows, and the action families.
- A tab is the first cell of a row in the spec's tab table (`| Tab | What is on it |`); each of
  its rows is a whole item of that row. An action family is the bold name that opens a list
  item (`- **Keyboard shortcut:** …`), since a bare word such as "Prompt" is everywhere. Names compare without case and without the part
  in brackets.
- Finished tickets: every V1–V6 ticket (archive/tickets/) and every v7–v7.9 ticket, each on
  exactly one `Tickets:` line. A later version's ticket may be listed (closing one that changes
  what the user sees adds it), at most once, and must exist.
- V1–V6 tickets are finished and mirrored as closed GitHub issues: without archive/tickets/ they
  aren't looked up, and the last line says so.
- The built spec and the tickets are git-ignored: without the spec the check says it was
  skipped and passes, so a fresh clone and CI pass.
"""
import argparse
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
SPEC = ROOT / "docs/v1-v7.9/spec/SPEC-what-is-built.md"
ARCHIVE = ROOT / "archive/tickets"
BUILT = ["v7", "v7.7", "v7.8", "v7.9"]  # every ticket of these is finished (resolved or wontfix)


def plain(name):
    """Lower case, the part in brackets and a leading symbol (▶) gone."""
    name = re.sub(r"\s*\([^)]*\)", "", name).strip().lower()
    return re.sub(r"^[^\w/]+", "", name).strip()


def mind_map(path):
    """(tab, its rows) pairs and the action family names, from the map's indented nodes."""
    nodes = []
    for line in path.read_text().splitlines():
        m = re.match(r"^( *)n\d+\[\"`(.*)`\"\]$", line)
        if m:
            nodes.append((len(m.group(1)) // 2, m.group(2)))
    tabs, families = [], []
    for i, (depth, text) in enumerate(nodes):
        kids = []
        for d, t in nodes[i + 1:]:
            if d <= depth:
                break
            if d == depth + 1:
                kids.append(t)
        if text == "Tabs":
            for tab in kids:
                j = next(k for k, n in enumerate(nodes) if n[1] == tab and n[0] == depth + 1)
                rows = []
                for d, t in nodes[j + 1:]:
                    if d <= depth + 1:
                        break
                    if d == depth + 2:
                        rows.append(t)
                tabs.append((tab, rows))
        elif text == "Action families":
            families = kids
    return tabs, families


def names(spec, tabs, families):
    """Each name the spec doesn't mention, and how many were checked."""
    # Review: only the tab table, each row's text without backticks.
    lines = spec.splitlines()
    start = next((i for i, l in enumerate(lines) if l.startswith("| Tab | What is on it |")), None)
    table = {}
    for line in lines[start + 2:] if start is not None else []:
        if not line.startswith("|"):
            break
        cells = [c.strip() for c in line.strip().strip("|").split("|")]
        table[plain(cells[0])] = " ".join(cells[1:]).replace("`", "").lower()
    missing, checked = [], 0
    for tab, rows in tabs:
        checked += 1
        row = table.get(plain(tab))
        if row is None:
            missing.append(f"tab {tab}: not in the tab table")
            continue
        for name in rows:
            checked += 1
            # Review: a whole item of the row ("Quit", not "Quit" in "Quit until next login").
            item = rf"(?:^|[,:;(]\s*|\bor\s){re.escape(plain(name))}(?=\s*[,:;()]|\sor\b|$)"
            if not re.search(item, row):
                missing.append(f"tab row {tab} › {name}: not on {tab}'s row")
    # Review: the bold name that opens a list item, where the family is described.
    bold = [plain(b) for b in re.findall(r"(?m)^\s*- \*\*([^*]+)\*\*", spec)]
    for family in families:
        checked += 1
        name = plain(family)
        if not any(b == name or b.rstrip(":") == name for b in bold):
            missing.append(f"action family {family}: not named in bold (**{plain(family)}**)")
    return missing, checked


def finished():
    """Every finished ticket as (version, number) -> its file."""
    tickets = {}
    for f in ARCHIVE.glob("[0-9][0-9]-*.md"):
        tickets[("V1–V6", f.name[:2])] = f
    for version in BUILT:
        for f in (ROOT / "docs" / version / "tickets").glob("*/issues/*.md"):
            tickets[(version, f.name.split("-")[0])] = f
    return tickets


def listed(spec):
    """Every (version, number) on a `Tickets:` line, as often as it appears."""
    out = []
    for line in spec.splitlines():
        if not line.startswith("Tickets:"):
            continue
        for part in line.removeprefix("Tickets:").split("·"):
            m = re.match(r"\s*(V1–V6|v[\d.]+)\s+(.*)", part)
            if not m:
                out.append(("?", part.strip()))
                continue
            out += [(m.group(1), n.strip()) for n in m.group(2).split(",") if n.strip()]
    return out


def exists(version, number):
    if version == "V1–V6":
        if not ARCHIVE.is_dir():
            return True
        return any(ARCHIVE.glob(f"{number}-*.md"))
    return any((ROOT / "docs" / version / "tickets").glob(f"*/issues/{number}-*.md"))


def tickets(spec):
    done = finished()
    seen = {}
    for key in listed(spec):
        seen[key] = seen.get(key, 0) + 1
    findings = []
    for key in sorted(done, key=lambda k: (k[0] != "V1–V6", k)):
        if key not in seen:
            findings.append(f"ticket {key[0]} {key[1]}: on no Tickets: line")
    for key, count in sorted(seen.items()):
        if key[0] == "?":
            findings.append(f"Tickets: line part {key[1]!r}: no version")
        elif count > 1:
            findings.append(f"ticket {key[0]} {key[1]}: on {count} Tickets: lines")
        elif key not in done and not exists(*key):
            findings.append(f"ticket {key[0]} {key[1]}: listed, but no such ticket")
    return findings, len(done)


def main():
    args = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    args.add_argument("--spec", type=pathlib.Path, default=SPEC)
    args.add_argument("--map", type=pathlib.Path, default=ROOT / "docs/mind-map.md")
    a = args.parse_args()
    if not a.spec.is_file():
        print("built spec not here: skipped")
        return 0
    spec = a.spec.read_text()
    missing, checked = names(spec, *mind_map(a.map))
    problems, count = tickets(spec)
    for finding in missing + problems:
        print(f"built spec: {finding}")
    if missing or problems:
        print(f"built spec: {len(missing) + len(problems)} finding(s)")
        return 1
    skipped = "" if ARCHIVE.is_dir() else " · V1–V6 not looked up: no archive/tickets here"
    print(f"built spec: ok · {checked} names (tabs, tab rows, action families) · {count} finished tickets, each on one Tickets: line{skipped}")
    return 0


if __name__ == "__main__":
    sys.exit(main())

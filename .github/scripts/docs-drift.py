#!/usr/bin/env python3
"""Docs drift: fail when a tracked doc names a repo path that doesn't exist, or a backticked code
name that no tracked source file contains any more (e.g. `AGENT_TABLE` after it became AgentKind).

Usage: .github/scripts/docs-drift.py        (from the repo root; prints each finding, exit 1 if any)

Checked: tracked Markdown outside archive/ and assets/. A path under a git-ignored folder (the
local docs/v*/ tickets) is skipped, since a CI checkout doesn't have it. Code names are
backticked `Type::name` paths and SCREAMING_CASE constants; each part must appear as a word in a
tracked .rs, .sh, .py, .toml, .yml or .json file. KNOWN lists the paths that are right as written.
"""
import pathlib
import re
import subprocess
import sys


def git(*args):
    return subprocess.run(["git", *args], capture_output=True, text=True, check=True).stdout


# Paths that don't exist on purpose, with why.
KNOWN = {
    "docs/adr/": "the ADR folder v7.10 enhancement 4 creates",
    "../.claude/skills": "the .agents/skills symlink's target, relative to .agents/",
}

tracked = git("ls-files").split("\n")
docs = [f for f in tracked if f.endswith(".md") and not f.startswith(("archive/", "assets/"))]
code_files = [f for f in tracked if f.endswith((".rs", ".sh", ".py", ".toml", ".yml", ".yaml", ".json"))]
words = set()
for f in code_files:
    try:
        words.update(re.findall(r"\w+", pathlib.Path(f).read_text(errors="ignore")))
    except OSError:
        pass

path_re = re.compile(
    r"(?<![\w/.~$-])((?:\.\./)*(?:src|core|scripts|docs|testdata|packaging|extension|\.claude|\.github|\.agents)/[\w./-]+?)"
    r"(?::\d+(?:-\d+)?)?(?=[`)\s,;'\"]|$)"
)
code_re = re.compile(r"`((?:[A-Za-z_]\w*::)+[A-Za-z_]\w*)(?:\(\))?`|`([A-Z][A-Z0-9]*(?:_[A-Z0-9]+)+)`")


def ignored(path):
    # A file inside, so folder patterns (docs/v*/) match a folder this checkout doesn't have.
    return any(
        subprocess.run(["git", "check-ignore", "-q", "--no-index", p], stderr=subprocess.DEVNULL).returncode == 0
        for p in (path, path.rstrip("/") + "/x")
    )


findings = []
for f in docs:
    base = pathlib.PurePosixPath(f).parent
    for n, line in enumerate(pathlib.Path(f).read_text(errors="ignore").splitlines(), 1):
        for m in path_re.finditer(line):
            raw = m.group(1).rstrip(".")
            if any(c in raw for c in "<*{") or raw.endswith("/NN") or raw in KNOWN:
                continue
            hits = [pathlib.Path(raw), pathlib.Path(base / raw)]
            if not any(h.exists() for h in hits) and not any(ignored(str(h)) for h in hits):
                findings.append(f"{f}:{n}: no such path {raw}")
        for m in code_re.finditer(line):
            name = m.group(1) or m.group(2)
            missing = [p for p in name.split("::") if p not in words]
            if missing:
                findings.append(f"{f}:{n}: `{name}` isn't in the code ({', '.join(missing)})")

print("\n".join(findings) or f"docs drift: {len(docs)} docs ok")
sys.exit(1 if findings else 0)

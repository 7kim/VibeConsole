#!/usr/bin/env python3
"""Build the mind map page (HTML) from docs/mind-map.md, the map the terminal's lists
generate (v7.9 ticket 21; tickets 76 and this page's redesign, 30 Nov 2026).

    python3 scripts/build-mind-map-page.py [out.html]
    python3 scripts/build-mind-map-page.py --check

Reads docs/mind-map.md only and never changes it. The page has three parts: the tabs and
their rows, a grid of which controls can use which action families, and every family with
the actions it lists. Publish the output as index.html to the same artifact, never a new one:
"VibeConsole Mind Map", https://claude.ai/artifact/52wdc2tLCaxth9cTWCJ9cL
(slug 20a9f74d-55a2-4dd0-8fc1-bdec050a4e99; v7.9 ticket 186).

Build from a clean, pushed master, publish, then set PUBLISHED to the commit the page names.
`--check` (version-end runs it) says when docs/mind-map.md has changed since that commit. It
only reports: nothing is published and the exit is 0."""
import html
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PUBLISHED = "97bed7d"  # the commit the live page was built from (v9 ticket 196)
NODE = re.compile(r'^( *)n\d+\["`(.*)`"\]$')


def tree(text):
    """The Mermaid mindmap as nested (label, children) pairs, from its indentation."""
    block = text.split("```mermaid\n", 1)[1].split("```", 1)[0]
    root = ("", [])
    stack = [(-1, root)]
    for line in block.splitlines():
        found = NODE.match(line)
        if not found:
            continue
        depth = len(found.group(1))
        node = (found.group(2), [])
        while stack[-1][0] >= depth:
            stack.pop()
        stack[-1][1][1].append(node)
        stack.append((depth, node))
    return root[1][0]


def branch(node, name):
    return next(child for child in node[1] if child[0] == name)


def short(family):
    return family.split(" (")[0]


def matrix(families, kinds):
    """SVG: families down the side, control kinds across, a dot where one is offered."""
    label_w, col_w, head_h, row_h = 290, 74, 58, 26
    width = label_w + col_w * len(kinds) + 12
    height = head_h + row_h * len(families) + 8
    out = [
        f'<svg viewBox="0 0 {width} {height}" role="img" aria-label="Which action families '
        f'each kind of control can use: a dot marks a family the control is offered in Configure.">'
    ]
    for i, (name, _) in enumerate(kinds):
        x = label_w + col_w * i + col_w / 2
        lines = name.split(" ")
        for j, part in enumerate(lines):
            y = head_h - 12 - 14 * (len(lines) - 1 - j)
            out.append(
                f'<text x="{x}" y="{y}" text-anchor="middle" font-size="12" '
                f'font-weight="600" fill="currentColor">{html.escape(part)}</text>'
            )
    out.append(
        f'<line x1="0" y1="{head_h}" x2="{width}" y2="{head_h}" stroke="currentColor" '
        f'stroke-opacity="0.35"/>'
    )
    for r, family in enumerate(families):
        y = head_h + row_h * r
        if r % 2:
            out.append(
                f'<rect x="0" y="{y}" width="{width}" height="{row_h}" fill="currentColor" '
                f'fill-opacity="0.045"/>'
            )
        out.append(
            f'<text x="8" y="{y + 17}" font-size="12.5" fill="currentColor">'
            f"{html.escape(family)}</text>"
        )
        offered = [family in allowed for _, allowed in kinds]
        if not any(offered):
            out.append(
                f'<text x="{label_w + 8}" y="{y + 17}" font-size="12" font-style="italic" '
                f'fill="currentColor" fill-opacity="0.6">none</text>'
            )
        for i, yes in enumerate(offered):
            if yes:
                cx = label_w + col_w * i + col_w / 2
                out.append(
                    f'<circle cx="{cx}" cy="{y + row_h / 2}" r="6" fill="var(--accent)"/>'
                )
    for i in range(len(kinds) + 1):
        x = label_w + col_w * i
        out.append(
            f'<line x1="{x}" y1="{head_h}" x2="{x}" y2="{height - 8}" stroke="currentColor" '
            f'stroke-opacity="0.12"/>'
        )
    out.append("</svg>")
    return "\n".join(out)


def mind_map_svg(tabs, devices, families, gaps):
    """SVG: a left-to-right tree (VibeConsole -> tabs, devices, families), gap nodes beside
    the family they belong to."""
    x_root, x_branch, x_leaf, x_gap, row_h = 16, 150, 300, 540, 24
    rows = []  # (branch, leaf label, [gap texts])
    for name, _ in tabs:
        rows.append(("Tabs", name, []))
    for name, _ in devices:
        rows.append(("Devices", name, []))
    for name, _ in families:
        rows.append(("Action families", short(name), [g for g in gaps if g[0] == short(name)]))
    y, placed, spans = 16, [], {}
    for i, (branch_name, leaf, leaf_gaps) in enumerate(rows):
        if i and rows[i - 1][0] != branch_name:
            y += row_h  # a blank row between branches
        placed.append((branch_name, leaf, leaf_gaps, y))
        spans.setdefault(branch_name, []).append(y)
        y += row_h * max(1, len(leaf_gaps))
    height = y + 8
    width = 1120
    mid = lambda ys: (min(ys) + max(ys)) / 2
    root_y = mid([mid(v) for v in spans.values()])
    curve = lambda x1, y1, x2, y2: (
        f'<path d="M{x1} {y1} C{(x1 + x2) / 2} {y1}, {(x1 + x2) / 2} {y2}, {x2} {y2}" '
        f'fill="none" stroke="currentColor" stroke-opacity="0.3"/>'
    )
    out = [
        f'<svg viewBox="0 0 {width} {height}" role="img" aria-label="Mind map: VibeConsole\'s '
        f'tabs, devices and action families, with each gap found in the code beside its family.">'
    ]
    out.append(f'<rect x="{x_root}" y="{root_y - 14}" width="112" height="28" rx="14" fill="var(--accent)"/>')
    out.append(f'<text x="{x_root + 56}" y="{root_y + 4}" text-anchor="middle" font-size="13" font-weight="700" fill="var(--on-accent)">VibeConsole</text>')
    for branch_name, ys in spans.items():
        by = mid(ys)
        out.append(curve(x_root + 112, root_y, x_branch, by))
        out.append(f'<text x="{x_branch + 4}" y="{by + 4}" font-size="13" font-weight="700" fill="currentColor">{html.escape(branch_name)}</text>')
    for branch_name, leaf, leaf_gaps, ly in placed:
        out.append(curve(x_branch + 118, mid(spans[branch_name]), x_leaf - 6, ly))
        out.append(f'<circle cx="{x_leaf - 2}" cy="{ly}" r="3" fill="currentColor" fill-opacity="0.55"/>')
        out.append(f'<text x="{x_leaf + 6}" y="{ly + 4}" font-size="12.5" fill="currentColor">{html.escape(leaf)}</text>')
        for k, (_, fact, _) in enumerate(leaf_gaps):
            gy = ly + row_h * k
            out.append(f'<path d="M{x_leaf + 200} {ly} C{x_gap - 30} {ly}, {x_gap - 30} {gy}, {x_gap} {gy}" fill="none" stroke="var(--warn)" stroke-dasharray="3 3"/>')
            out.append(f'<rect x="{x_gap}" y="{gy - 10}" width="{width - x_gap - 8}" height="20" rx="4" fill="var(--warn-bg)" stroke="var(--warn)"/>')
            out.append(f'<text x="{x_gap + 8}" y="{gy + 4}" font-size="11.5" fill="currentColor"><tspan font-weight="700" fill="var(--warn)">GAP</tspan>  {html.escape(fact)}</text>')
    out.append("</svg>")
    return "\n".join(out)


def press_svg(hold_gaps):
    """UML state machine of one press: where the one-second hold applies, and where it
    doesn't. Hold gaps hang off the plain-press path."""
    w, h = 1000, 262 + 16 * len(hold_gaps)
    box = lambda x, y, bw, label, sub="": (
        f'<rect x="{x}" y="{y}" width="{bw}" height="{46 if sub else 34}" rx="10" fill="var(--panel)" stroke="currentColor"/>'
        f'<text x="{x + bw / 2}" y="{y + 21}" text-anchor="middle" font-size="13" font-weight="600" fill="currentColor">{label}</text>'
        + (f'<text x="{x + bw / 2}" y="{y + 37}" text-anchor="middle" font-size="11" fill="currentColor" fill-opacity="0.7">{sub}</text>' if sub else "")
    )
    arrow = lambda d, label="", lx=0, ly=0, anchor="middle": (
        f'<path d="{d}" fill="none" stroke="currentColor" marker-end="url(#head)"/>'
        + (f'<text x="{lx}" y="{ly}" text-anchor="{anchor}" font-size="11.5" fill="currentColor">{label}</text>' if label else "")
    )
    out = [
        f'<svg viewBox="0 0 {w} {h}" role="img" aria-label="UML state machine of one press: a press goes to a choice; held actions wait one second and fire, and release, pause or clear cancels them; plain actions fire at once. The gaps are actions that take the plain path.">',
        '<defs><marker id="head" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0 0 L10 5 L0 10 z" fill="currentColor"/></marker></defs>',
        '<circle cx="30" cy="90" r="8" fill="currentColor"/>',
        arrow("M38 90 H88"),
        box(90, 73, 110, "Idle"),
        arrow("M200 90 H300", "press", 250, 82),
        '<path d="M330 66 L354 90 L330 114 L306 90 Z" fill="var(--panel)" stroke="currentColor"/>',
        arrow("M354 90 H470", "[held]", 412, 82),
        box(472, 67, 150, "Holding", "keys released first"),
        arrow("M622 90 H760", "after 1 s", 691, 82),
        box(762, 73, 150, "Fires"),
        arrow("M547 113 V150 H125 V107", "release · pause · clear: nothing sent", 336, 142),
        arrow("M330 66 V46 H837 V73", "[plain] fires at once", 584, 38),
        '<path d="M837 107 V196 H165 V107" fill="none" stroke="currentColor" stroke-opacity="0.45" marker-end="url(#head)"/>',
        '<text x="501" y="190" text-anchor="middle" font-size="11.5" fill="currentColor" fill-opacity="0.75">done · back to Idle</text>',
    ]
    out.append(f'<text x="330" y="234" font-size="12" font-weight="700" fill="var(--warn)">Gaps on the plain path ({len(hold_gaps)})</text>')
    for i, (family, fact, _) in enumerate(hold_gaps):
        out.append(f'<text x="330" y="{254 + 16 * i}" font-size="11.5" fill="currentColor">{html.escape(family)}: {html.escape(fact)}</text>')
    out.append("</svg>")
    return "\n".join(out)


def page(text, commit):
    root = tree(text)
    tabs = branch(root, "Tabs")[1]
    devices = branch(root, "Devices")
    families = branch(root, "Action families")[1]
    akai = branch(devices, "Akai MPK mini")[1]
    xbox = branch(devices, "Xbox controller")[1][0]
    kinds = [(name, set(kids[0][0].split(" · "))) for name, kids in akai]
    kinds.append(("Xbox buttons", set(xbox[1][0][0].split(" · "))))
    akai_devices = [(d[0], d[1]) for d in devices[1]]
    buttons = xbox[0].split(": ", 1)[1]
    gaps = []
    for fact, kids in next((n[1] for n in root[1] if n[0] == "Gaps"), []):
        family, what = fact.split(": ", 1)
        gaps.append((family, what, kids[0][0].removeprefix("checked by: ") if kids else ""))
    hold_gaps = [g for g in gaps if "press" in g[1] or "held" in g[1] or "hold" in g[1]]
    gap_rows = "\n".join(
        f'<li><b>{html.escape(f)}</b> {html.escape(w)}<span class="check">checked by: {html.escape(c)}</span></li>'
        for f, w, c in gaps
    )

    tab_cards = "\n".join(
        f'<article class="tab"><h3><span class="key">{html.escape(name.split(" ", 1)[0])}</span>'
        f'{html.escape(name.split(" ", 1)[1])}</h3><ul>'
        + "".join(f"<li>{html.escape(row)}</li>" for row, _ in rows)
        + "</ul></article>"
        for name, rows in tabs
    )
    family_cards = []
    for name, options in families:
        about = name[len(short(name)) :].strip()
        about = about[1:-1] if about.startswith("(") and about.endswith(")") else about
        used = sum(short(name) in allowed for _, allowed in kinds)
        body = (
            "<ul>" + "".join(f"<li>{html.escape(o)}</li>" for o, _ in options) + "</ul>"
            if options
            else '<p class="none">Set up in Configure: what it does comes from what you pick there.</p>'
        )
        family_cards.append(
            f'<article class="family{" wide" if len(options) > 8 else ""}">'
            f"<h3>{html.escape(short(name))}</h3>"
            + "".join(
                f'<p class="gap">GAP · {html.escape(w)}</p>' for f, w, _ in gaps if f == short(name)
            )
            + (f'<p class="about">{html.escape(about)}</p>' if about else "")
            + f'<p class="used">{used} of {len(kinds)} control kinds'
            + (f" · {len(options)} actions" if options else "")
            + "</p>"
            + body
            + "</article>"
        )

    return f"""<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>VibeConsole Mind Map</title>
<meta name="claude:search" content="A mind map of a controller-mapping terminal app: its tabs, devices and action families drawn as a branching tree, with gaps found in the code marked in orange. A dot grid shows which kinds of control can use which families, and cards list each family's actions. Also a feature map or site map.">
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Space+Grotesk:wght@500;700&family=Inter:wght@400;500;600&family=JetBrains+Mono:wght@400&display=swap">
<style>
/* Layout: header, then three stacked sections (tabs, the control x family grid, family cards). */
:root {{
  --bg: #f4f5f8; --panel: #ffffff; --fg: #1b1f29; --muted: #586174; --line: #d8dce5; --accent: #3557d6; --on-accent: #ffffff; --warn: #b3541e; --warn-bg: #fbeee6;
  --display: "Space Grotesk", "Segoe UI", system-ui, sans-serif;
  --body: "Inter", system-ui, -apple-system, sans-serif;
  --mono: "JetBrains Mono", ui-monospace, monospace;
}}
@media (prefers-color-scheme: dark) {{ :root:not([data-theme="light"]) {{
  --bg: #111318; --panel: #191c24; --fg: #e5e8ef; --muted: #98a1b5; --line: #2b303d; --accent: #8aa3ff; --on-accent: #111318; --warn: #f0965e; --warn-bg: #2e2019; color-scheme: dark }} }}
:root[data-theme="dark"] {{ --bg: #111318; --panel: #191c24; --fg: #e5e8ef; --muted: #98a1b5; --line: #2b303d; --accent: #8aa3ff; --on-accent: #111318; --warn: #f0965e; --warn-bg: #2e2019; color-scheme: dark }}
body {{ margin: 0; background: var(--bg); color: var(--fg); font-family: var(--body); line-height: 1.5;
  padding-left: max(16px, env(safe-area-inset-left, 0px)); padding-right: max(16px, env(safe-area-inset-right, 0px)); padding-block: 28px 48px; }}
main {{ max-width: 1180px; margin: 0 auto; display: grid; gap: 40px; }}
header {{ display: grid; gap: 8px; max-width: 70ch; }}
h1 {{ font-family: var(--display); font-weight: 700; font-size: 1.9rem; margin: 0; text-wrap: balance; }}
h2 {{ font-family: var(--display); font-weight: 600; font-size: 1.25rem; margin: 0; }}
h3 {{ font-family: var(--display); font-weight: 600; font-size: 1rem; margin: 0; }}
p {{ margin: 0; }}
.lede {{ color: var(--muted); }}
.meta {{ font-family: var(--mono); font-size: 0.78rem; color: var(--muted); overflow-wrap: anywhere; }}
.meta b {{ color: var(--accent); font-weight: 400; }}
section {{ display: grid; gap: 14px; }}
section > .lede {{ max-width: 70ch; }}
.tabs {{ display: grid; gap: 12px; grid-template-columns: repeat(auto-fill, minmax(190px, 1fr)); }}
.tab, .family {{ background: var(--panel); border: 1px solid var(--line); border-radius: 8px; padding: 12px 14px; display: grid; gap: 6px; align-content: start; min-width: 0; }}
.tab h3 {{ display: flex; gap: 8px; align-items: baseline; }}
.key {{ font-family: var(--mono); font-size: 0.8rem; color: var(--accent); border: 1px solid var(--line); border-radius: 4px; padding: 0 5px; }}
ul {{ margin: 0; padding-left: 1.1em; display: grid; gap: 2px; font-size: 0.9rem; }}
figure {{ margin: 0; background: var(--panel); border: 1px solid var(--line); border-radius: 8px; padding: 14px; display: grid; gap: 10px; }}
.scroll {{ overflow-x: auto; }}
figure svg {{ display: block; width: 100%; min-width: 640px; height: auto; color: var(--fg); font-family: var(--body); }}
figcaption {{ color: var(--muted); font-size: 0.9rem; max-width: 80ch; }}
.families {{ display: grid; gap: 12px; grid-template-columns: repeat(auto-fill, minmax(240px, 1fr)); }}
.family.wide {{ grid-row: span 2; }}
.about {{ color: var(--muted); font-size: 0.88rem; }}
.used {{ font-family: var(--mono); font-size: 0.75rem; color: var(--accent); letter-spacing: 0.02em; }}
.gap {{ font-size: 0.82rem; color: var(--warn); font-weight: 600; }}
.gaps {{ margin: 0; padding: 0; list-style: none; display: grid; gap: 8px; }}
.gaps li {{ background: var(--warn-bg); border: 1px solid var(--warn); border-radius: 8px; padding: 10px 12px; display: grid; gap: 2px; }}
.gaps b {{ color: var(--warn); }}
.check {{ font-family: var(--mono); font-size: 0.75rem; color: var(--muted); overflow-wrap: anywhere; }}
figure svg.wide {{ min-width: 860px; }}
.none {{ color: var(--muted); font-size: 0.85rem; font-style: italic; }}
</style>
</head>
<body>
<main>
<header>
  <h1>VibeConsole mind map</h1>
  <p class="lede">A mind map of the tabs, devices and action families, the gaps found in the code, which families each kind of control can use, and every family with the actions it lists. Built from the terminal's own lists, so it changes when they do.</p>
  <p class="meta">source <b>docs/mind-map.md</b> · commit <b>{html.escape(commit)}</b> · rebuild <b>VIBECONSOLE_WRITE_MAP=1 cargo test mind_map</b>, then <b>python3 scripts/build-mind-map-page.py</b></p>
</header>
<section>
  <h2>Mind map</h2>
  <figure>
    <div class="scroll">
{mind_map_svg(tabs, akai_devices, families, gaps).replace("<svg ", '<svg class="wide" ', 1)}
    </div>
    <figcaption>VibeConsole's three parts: the tabs you move between, the devices you press, and the action families a control can run. Orange boxes are gaps found by calling the code (below); each disappears from the map when it's fixed.</figcaption>
  </figure>
</section>
<section>
  <h2>Gaps</h2>
  <p class="lede">The rule they test: a risky control fires only after a one-second hold, and a release, pause or clear cancels it. Today the hold is forced for terminal commands, an app that closes on its second press, the two Fedora updates, Suspend, Shut down, Restart, Log out, Empty trash and Controller off. A sequence is held when one of its steps is, also inside a saved sequence, except a terminal command or an app. For everything else it's a choice in Configure ("Fire when").</p>
  <figure>
    <div class="scroll">
{press_svg(hold_gaps).replace("<svg ", '<svg class="wide" ', 1)}
    </div>
    <figcaption>UML state machine of one press. Held actions wait in Holding and can still be cancelled; plain actions fire at once. The gaps listed under it take the plain path unless you choose Held.</figcaption>
  </figure>
  <ul class="gaps">
{gap_rows}
  </ul>
</section>
<section>
  <h2>Tabs</h2>
  <p class="lede">Press the number to jump to a tab. Prompts, Apps &amp; profiles and Insights fill their rows from your own setup.</p>
  <div class="tabs">
{tab_cards}
  </div>
</section>
<section>
  <h2>Which controls can use which families</h2>
  <figure>
    <div class="scroll">
{matrix([short(f) for f, _ in families], kinds)}
    </div>
    <figcaption>A dot means Configure offers that family for that kind of control; "none" means no control is offered it. Pads, piano keys and Xbox buttons take press actions; knobs and the joystick take a smaller set. Xbox buttons: {html.escape(buttons)}.</figcaption>
  </figure>
</section>
<section>
  <h2>Action families</h2>
  <p class="lede">Each family as Configure lists it, with the actions it offers where VibeConsole has a fixed list.</p>
  <div class="families">
{chr(10).join(family_cards)}
  </div>
</section>
</main>
</body>
</html>
"""


def check():
    """One line when the live page is behind docs/mind-map.md; nothing when it's current."""
    then = subprocess.run(
        ["git", "-C", str(ROOT), "show", f"{PUBLISHED}:docs/mind-map.md"], capture_output=True, text=True
    )
    if then.returncode:
        print(f"can't tell if the mind map page is current: commit {PUBLISHED} isn't in this clone")
    elif then.stdout != (ROOT / "docs" / "mind-map.md").read_text():
        print(f"publish the mind map again: docs/mind-map.md changed since {PUBLISHED}")


def main():
    if sys.argv[1:] == ["--check"]:
        return check()
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "target" / "mind-map.html"
    text = (ROOT / "docs" / "mind-map.md").read_text()
    commit = subprocess.run(
        ["git", "-C", str(ROOT), "rev-parse", "--short", "HEAD"],
        capture_output=True, text=True, check=True,
    ).stdout.strip()
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(page(text, commit))
    print(out)


if __name__ == "__main__":
    main()

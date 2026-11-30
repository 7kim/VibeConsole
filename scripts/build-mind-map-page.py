#!/usr/bin/env python3
"""Build the mind map page (HTML) from docs/mind-map.md, the map the terminal's lists
generate (v7.9 ticket 21; tickets 76 and this page's redesign, 30 Nov 2026).

    python3 scripts/build-mind-map-page.py [out.html]

Reads docs/mind-map.md only and never changes it. The page has three parts: the tabs and
their rows, a grid of which controls can use which action families, and every family with
the actions it lists. Publish the output to the same artifact link."""
import html
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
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
                f'fill="currentColor" fill-opacity="0.6">not offered on any control</text>'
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


def page(text, commit):
    root = tree(text)
    tabs = branch(root, "Tabs")[1]
    devices = branch(root, "Devices")
    families = branch(root, "Action families")[1]
    akai = branch(devices, "Akai MPK mini")[1]
    xbox = branch(devices, "Xbox controller")[1][0]
    kinds = [(name, set(kids[0][0].split(" · "))) for name, kids in akai]
    kinds.append(("Xbox buttons", set(xbox[1][0][0].split(" · "))))
    buttons = xbox[0].split(": ", 1)[1]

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
            + (f'<p class="about">{html.escape(about)}</p>' if about else "")
            + f'<p class="used">{used} of {len(kinds)} control kinds'
            + (f" · {len(options)} actions" if options else "")
            + "</p>"
            + body
            + "</article>"
        )

    return f"""<title>VibeConsole Mind Map</title>
<meta name="claude:viewport-fit-sides" content="cover">
<link rel="stylesheet" href="https://fonts.googleapis.com/css2?family=Space+Grotesk:wght@500;700&family=Inter:wght@400;500;600&family=JetBrains+Mono:wght@400&display=swap">
<style>
/* Layout: header, then three stacked sections (tabs, the control x family grid, family cards). */
:root {{
  --bg: #f4f5f8; --panel: #ffffff; --fg: #1b1f29; --muted: #586174; --line: #d8dce5; --accent: #3557d6;
  --display: "Space Grotesk", "Segoe UI", system-ui, sans-serif;
  --body: "Inter", system-ui, -apple-system, sans-serif;
  --mono: "JetBrains Mono", ui-monospace, monospace;
}}
@media (prefers-color-scheme: dark) {{ :root:not([data-theme="light"]) {{
  --bg: #111318; --panel: #191c24; --fg: #e5e8ef; --muted: #98a1b5; --line: #2b303d; --accent: #8aa3ff; color-scheme: dark }} }}
:root[data-theme="dark"] {{ --bg: #111318; --panel: #191c24; --fg: #e5e8ef; --muted: #98a1b5; --line: #2b303d; --accent: #8aa3ff; color-scheme: dark }}
body {{ background: var(--bg); color: var(--fg); font-family: var(--body); line-height: 1.5;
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
.none {{ color: var(--muted); font-size: 0.85rem; font-style: italic; }}
</style>
<main>
<header>
  <h1>VibeConsole mind map</h1>
  <p class="lede">The ten tabs, which action families each kind of control can use, and every family with the actions it lists. Built from the terminal's own lists, so it changes when they do.</p>
  <p class="meta">source <b>docs/mind-map.md</b> · commit <b>{html.escape(commit)}</b> · rebuild <b>VIBECONSOLE_WRITE_MAP=1 cargo test mind_map</b>, then <b>python3 scripts/build-mind-map-page.py</b></p>
</header>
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
    <figcaption>A dot means Configure offers that family for that kind of control. Pads, piano keys and Xbox buttons take press actions; knobs and the joystick take a smaller set. Xbox buttons: {html.escape(buttons)}.</figcaption>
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
"""


def main():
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

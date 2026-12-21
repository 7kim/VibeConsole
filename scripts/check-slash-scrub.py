# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""v9 ticket 66: slash-commands.py's scrub, comparison and save, on made-up panes. Starts no agent.

Run: uv run scripts/check-slash-scrub.py
"""
import importlib.util
from pathlib import Path
import tempfile

spec = importlib.util.spec_from_file_location("slash", Path(__file__).with_name("slash-commands.py"))
slash = importlib.util.module_from_spec(spec)
spec.loader.exec_module(slash)

RULE = "─" * 160
PRIVATE = ["acme-payroll", "deploy-acme", "Ship the payroll", "Claude Max", "ana@acme.test", "1efe272a", "lshr4i28",
           "secret-branch", "Fix Ana", "49%", "08:15"]

claude = f"""\
 ▐▛███▛█   Claude Code v9.8.7
▝▜██████▀  Opus 7 · Claude Max · ana@acme.test
 ▝▝   ▝▝   /tmp/vc-slash-lshr4i28/work-claude

  ❯ ✔ acme-payroll                 9 tools
  MCP servers
  ❯ /clear                         Ship the payroll
    /deploy-acme                   Ship the payroll (user)
    /clear-acme-payroll            Ship the payroll
{RULE[:150]} secret-branch ─
❯\u00a0/clear
{RULE}
❯ Try "Fix Ana's bug"
  ↑/↓ to navigate · enter to view · esc to close
claude --resume 1efe272a-82ce-4eba-96f5-454875dbaa51
Pane is dead (status 0, Tue Dec 22 08:15:05 2026)
"""
codex = """\
  >_ OpenAI Codex (v0.200.1-beta.2)
     /tmp/vc-slash-lshr4i28/work-codex
🔌  MCP Tools
  • acme-payroll: connected (2 tools)
  ← for agents · ? for shortcuts        ⚠ 5h limit: 49% left
  codex resume 1efe272a-82ce-4eba-96f5-454875dbaa51
"""
for raw in (claude, codex):
    clean = slash.scrub(raw)
    for text in PRIVATE:
        assert text not in clean, (text, clean)
    assert len(clean.splitlines()) == len(raw.splitlines())
    assert slash.scrub(clean) == clean, clean
clean = slash.scrub(claude)
# What the fixture test reads is still there, also on a line that was removed.
for kept in ("Claude Code v9.8.7", "\n  MCP servers\n", f"\n{RULE}\n❯\u00a0/clear\n", "esc to close",
             "claude --resume 00000000", "Pane is dead (status 0"):
    assert kept in clean, (kept, clean)
assert slash.scrub('Unknown command: /clear by ana\n') == "[removed] /clear\n"
assert slash.versions({"claude-mcp-pasted.txt": clean, "codex-mcp-pasted.txt": slash.scrub(codex)}) == \
    ("9.8.7", "0.200.1-beta.2")

# Text left in the input box still reads as left there, whatever follows the command or its mark.
for box in ("❯ /clear-acme", "› /clear-acme", "›\u00a0/clear ana", "❯\u00a0/clear-acme"):
    clean_box = slash.scrub(f"{RULE}\n{box}\n").splitlines()[1]
    assert clean_box[0] == box[0] and "/clear" in clean_box and "ana" not in clean_box and "acme" not in clean_box, clean_box

# Another version, model or MCP list is the same pane; another line is a changed one.
other = claude.replace("9.8.7", "9.9.0").replace("Opus 7", "Opus 8").replace("acme-payroll  ", "x\n  y")
assert slash.shape(clean) == slash.shape(slash.scrub(other))
assert slash.compare(clean, clean) == "unchanged"
assert slash.compare(clean, slash.scrub(claude.replace("  MCP servers\n", ""))) == "changed"
assert slash.compare(clean, slash.scrub(claude + "  Error: no\n")) == "unchanged but for +1 unrecognised lines"

# The committed fixtures are already scrubbed.
for pane in slash.FIXTURES.glob("*.txt"):
    assert slash.scrub(pane.read_text()) == pane.read_text(), pane

# Save replaces the panes and the README's one version line; a README without it saves nothing.
with tempfile.TemporaryDirectory() as tmp:
    slash.FIXTURES = Path(tmp)
    readme = slash.FIXTURES / "README.md"
    readme.write_text("# Title\n\n- Recorded 1 Jan 2026 with Claude Code 1.0.0 and Codex CLI 0.1.0.\n- More\n")
    slash.save({"claude-mcp.txt": "new\n"}, ("9.8.7", "0.200.1"))
    assert (slash.FIXTURES / "claude-mcp.txt").read_text() == "new\n"
    lines = readme.read_text().splitlines()
    assert lines[2].endswith("with Claude Code 9.8.7 and Codex CLI 0.200.1.") and "1 Jan 2026" not in lines[2], lines
    assert (lines[0], lines[3]) == ("# Title", "- More")
    assert not list(slash.FIXTURES.glob("*.new"))
    readme.write_text("# Title\n")
    try:
        slash.save({"claude-mcp.txt": "newer\n"}, ("9.8.7", "0.200.1"))
        raise AssertionError("saved without a version line")
    except SystemExit:
        assert (slash.FIXTURES / "claude-mcp.txt").read_text() == "new\n"

print("slash scrub: ok")

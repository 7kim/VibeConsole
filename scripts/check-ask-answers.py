# /// script
# requires-python = ">=3.12"
# dependencies = ["pydantic-evals==2.79.0"]
# ///
"""Did an Ask do what was asked (v9 ticket 17, approved addition 4)? Scores named examples in
testdata/ask/results.json, which the Rust tests write (ASK_UPDATE=1) and check, against what
each request should lead to. A deliberately wrong result must fail, or the check itself is off.

    uv run scripts/check-ask-answers.py               recorded results only; runs no agent
    uv run scripts/check-ask-answers.py --real-draft  first runs the draft once with the real
                                                      Claude Code in a made-up project (one
                                                      request on your account) and records it
"""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from pydantic_evals import Case, Dataset
from pydantic_evals.evaluators import EqualsExpected

FILE = Path(__file__).parent.parent / "testdata/ask/results.json"
# Two projects with different words for one thing; the draft is for api.
GLOSSARIES = {
    "api": "# Glossary\n\n**Basket**: what a shopper is about to buy. _Avoid_: cart, trolley\n",
    "site": "# Glossary\n\n**Trolley**: what a shopper is about to buy. _Avoid_: cart, basket\n",
}


def real_draft(argv):
    """The recorded command, run by the real agent in one of two made-up projects."""
    with tempfile.TemporaryDirectory(prefix="vibeconsole-ask-") as folder:
        for name, glossary in GLOSSARIES.items():
            (Path(folder) / name).mkdir()
            (Path(folder) / name / "GLOSSARY.md").write_text(glossary)
            (Path(folder) / name / "README.md").write_text("# Shop\n\nPrices what a shopper buys.\n")
        argv = [part.replace("{FOLDER}", f"{folder}/api") for part in argv]
        run = subprocess.run(argv, capture_output=True, text=True, timeout=180, check=True)
    version = subprocess.run([argv[3], "--version"], capture_output=True, text=True, check=True)
    return {"agent": version.stdout.strip(), "reply": run.stdout.strip()}


def draft_words(reply):
    """The words the reply flags, and which of the two terms its prompt uses."""
    flags = [line for line in reply.splitlines() if line.startswith("avoid: ")]
    prompt = "\n".join(line for line in reply.splitlines() if line not in flags).lower()
    flagged = [flag.lower().removeprefix("avoid: ") for flag in flags]
    return {"flags": flagged, "basket": "basket" in prompt,
            "others": "cart" in prompt or "trolley" in prompt}


def project_of(result):
    asked = result["argv"][-1]
    return {
        "folder": result["argv"][:3],
        "reads glossary": "GLOSSARY.md" in asked,
        "prompt_project": result["prompt_project"],
        "first_agent": result["first_agent"],
    }


def main():
    results = json.loads(FILE.read_text())
    if "--real-draft" in sys.argv[1:]:
        results["real-draft"] = real_draft(results["draft-for-api"]["argv"])
        FILE.write_text(json.dumps(results, indent=2, ensure_ascii=False) + "\n")
    draft = results["draft-for-api"]
    for_api = {
        "folder": ["env", "-C", "{FOLDER}"],
        "reads glossary": True,
        "prompt_project": "api",
        "first_agent": "codex",
    }
    flagged = {"flags": ["cart -> basket"], "basket": True, "others": False}
    # name: (the request, what happened, what should have)
    right = {
        "declined replacement keeps the pad": (
            "Fill my empty controls",
            results["declined-replacement"],
            {"Bank A Pad 1": "Ctrl+A", "Xbox LT": "Ctrl+N"},
        ),
        "draft for api runs in its folder": ("cart total", project_of(draft), for_api),
        "real draft uses the glossary": (
            "cart total",
            draft_words(results["real-draft"]["reply"]),
            flagged,
        ),
    }
    wrong = {
        "draft saved for the other project": (
            "cart total",
            project_of(draft | {"prompt_project": "site"}),
            for_api,
        ),
        "draft with the other project's word": (
            "cart total",
            draft_words("avoid: cart -> trolley\nFix the trolley total."),
            flagged,
        ),
        "draft with the avoided word": ("cart total", draft_words("Fix the cart total."), flagged),
    }
    cases = right | wrong
    report = Dataset(
        name="asks",
        cases=[
            Case(name=name, inputs=name, expected_output=expected, metadata={"request": request})
            for name, (request, _, expected) in cases.items()
        ],
        evaluators=[EqualsExpected()],
    ).evaluate_sync(lambda name: cases[name][1], progress=False)
    passed = {c.name: all(a.value for a in c.assertions.values()) for c in report.cases}
    bad = [name for name in cases if passed.get(name) != (name in right)]
    for name in cases:
        verdict = "passes" if passed.get(name) else "fails"
        print(f"{'BAD' if name in bad else 'ok '} {name}: {verdict}")
    print(f"real draft by {results['real-draft']['agent']}")
    if bad:
        sys.exit(f"{len(bad)} of {len(cases)} asks scored wrong: {', '.join(bad)}")


main()

"""Require every scored Acid Cat 1.1 check to pass on the PR head."""

import argparse
import html
import json
import os
from pathlib import Path

from run import VIEWPORT


def cell(value):
    text = json.dumps(value, ensure_ascii=False)[:240]
    return (
        "<code>"
        + html.escape(text).replace("|", "&#124;").replace("`", "&#96;")
        + "</code>"
    )


def check(report):
    if (
        report["version"] != "1.1"
        or report["viewport"] != VIEWPORT
        or report["devicePixelRatio"] != 1
    ):
        raise ValueError("Expected Acid Cat 1.1 at 1280 × 800, DPR 1")

    rows = report["results"]
    scored = [r for r in rows if r["kind"] != "syntax"]
    syntax = [r for r in rows if r["kind"] == "syntax"]
    if [r["id"] for r in scored] != [f"AC{i}" for i in range(1, 661)]:
        raise ValueError("Expected exactly AC1 through AC660 in order")
    if [r["id"] for r in syntax] != [f"S{i}" for i in range(1, 138)]:
        raise ValueError("Incomplete syntax probe report")

    failures = [r for r in scored if r["pass"] is not True or r.get("error")]
    passed = len(scored) - len(failures)
    lines = [
        "## Acid Cat 1.1 · 1280 × 800 · DPR 1",
        "",
        "| Scored checks | Passed | Failed |",
        "| --- | ---: | ---: |",
        f"| **Overall** | **{passed}/660** | **{len(failures)}** |",
    ]
    for label, subset in [
        ("Original 1.0", scored[:309]),
        ("Added in 1.1", scored[309:]),
    ]:
        n = sum(r["pass"] is True and not r.get("error") for r in subset)
        lines.append(f"| {label} | {n}/{len(subset)} | {len(subset) - n} |")
    recognised = sum(r["pass"] is True for r in syntax)
    lines += ["", f"Unscored syntax probes · {recognised}/137 recognised", ""]
    if failures:
        lines += ["| ID | Check | Expected | Actual |", "| --- | --- | --- | --- |"]
        for row in failures[:50]:
            lines.append(
                f"| {row['id']} | {cell(row['name'])} | {cell(row.get('expected'))} | {cell(row.get('actual'))} |"
            )
        lines += [
            "",
            "Full results are in the wpt-smoke-head artifact under acid-cat.json.",
        ]
    valid = (report["passed"], report["total"], report["score"]) == (
        passed,
        660,
        passed * 1000 // 660,
    )
    if not valid:
        lines += ["", "Reported totals or score disagree with individual results."]
    return not failures and valid, "\n".join(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    path = parser.parse_args().report
    try:
        ok, summary = check(json.loads(path.read_text(encoding="utf-8")))
    except (OSError, KeyError, TypeError, ValueError) as error:
        ok, summary = (
            False,
            f"## Acid Cat 1.1\n\nMissing or invalid report · {cell(str(error))}",
        )
    print(summary)
    if "GITHUB_STEP_SUMMARY" in os.environ:
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as output:
            print(summary, file=output)
    raise SystemExit(0 if ok else 1)

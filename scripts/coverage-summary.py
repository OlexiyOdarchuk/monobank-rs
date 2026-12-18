#!/usr/bin/env python3
"""Turn cargo-llvm-cov's JSON summary into a Markdown table of coverage per crate.

The coverage job (.github/workflows/coverage.yml) appends the output to the job summary
($GITHUB_STEP_SUMMARY), so a pull request shows what its tests do not reach without any
secret or outside service. Nothing here fails the build: there is no minimum yet.

Usage:  cargo llvm-cov report --json --summary-only --output-path coverage.json
        python3 scripts/coverage-summary.py coverage.json >> "$GITHUB_STEP_SUMMARY"

Code under `tests/`, `examples/` and `benches/` is left out by cargo-llvm-cov itself; the
modules named `tests.rs` are left out by the workflow. Unit-test modules inside a source
file still count, and they are always covered, so the numbers read a little high.
"""
import json
import pathlib
import re
import sys
from collections import defaultdict

KINDS = ("lines", "functions", "regions")
CRATE = re.compile(r"^crates/([^/]+)/")
FILES_SHOWN = 20
# cargo-llvm-cov writes absolute paths. Matching "/crates/" in those would take a checkout
# that sits under a directory of that name for a crate, so cut the working directory off first.
ROOT = pathlib.Path.cwd().as_posix() + "/"


def relative(filename: str) -> str:
    return filename.removeprefix(ROOT)


def percent(covered: int, count: int) -> str:
    return "n/a" if count == 0 else f"{100 * covered / count:.1f}%"


def cell(covered: int, count: int) -> str:
    return f"{percent(covered, count)} ({covered}/{count})"


def crate_of(filename: str) -> str:
    m = CRATE.match(relative(filename))
    return m.group(1) if m else "(other)"


def main() -> int:
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    export = json.loads(pathlib.Path(sys.argv[1]).read_text())
    files = export["data"][0]["files"]

    per_crate = defaultdict(lambda: {k: [0, 0] for k in KINDS})
    for f in files:
        crate = crate_of(f["filename"])
        for k in KINDS:
            per_crate[crate][k][0] += f["summary"][k]["covered"]
            per_crate[crate][k][1] += f["summary"][k]["count"]
    total = {k: [sum(c[k][0] for c in per_crate.values()), sum(c[k][1] for c in per_crate.values())] for k in KINDS}

    print("## Test coverage")
    print()
    print("| Crate | Lines | Functions | Regions |")
    print("|---|---|---|---|")
    for crate in sorted(per_crate):
        c = per_crate[crate]
        print(f"| `{crate}` | " + " | ".join(cell(*c[k]) for k in KINDS) + " |")
    print("| **Workspace** | " + " | ".join(f"**{cell(*total[k])}**" for k in KINDS) + " |")
    print()

    # The files with the most lines no test runs: where a review can ask for a case.
    gaps = []
    for f in files:
        lines = f["summary"]["lines"]
        missed = lines["count"] - lines["covered"]
        if missed:
            gaps.append((missed, lines["percent"], f["filename"]))
    gaps.sort(reverse=True)
    print("<details><summary>Files with the most uncovered lines</summary>")
    print()
    print("| File | Uncovered lines | Line coverage |")
    print("|---|---|---|")
    for missed, pct, name in gaps[:FILES_SHOWN]:
        print(f"| `{relative(name)}` | {missed} | {pct:.1f}% |")
    print()
    print("</details>")
    return 0


if __name__ == "__main__":
    sys.exit(main())

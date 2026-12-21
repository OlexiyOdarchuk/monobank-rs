"""Check every published spec path against its SDK crate's rustdoc aliases."""

import json
from pathlib import Path
import re
import sys

import yaml

ROOT = Path(__file__).resolve().parents[1]
SPECS = ROOT / "specs"
# Corporate also documents these public calls. PublicClient serves both APIs.
SHARED = {"/bank/currency", "/bank/sync"}


def paths(spec):
    entries = spec.get("paths")
    if not isinstance(entries, dict) or not entries or not all(
        isinstance(path, str) and path.startswith("/") for path in entries
    ):
        raise ValueError("expected a nonempty OpenAPI paths mapping")
    # The acquiring spec includes query parameters in some path keys.
    return {key.split("?", 1)[0] for key in entries}


# Search only outside examples, strings and comments. A URL inside a string
# can itself contain both // and /*. Inside a block comment only nesting matters.
TOKEN = re.compile(
    r'^[ \t]*#\[doc\(alias = "(?P<path>/[^"]+)"\)\]'
    r'|//[^\n]*|/\*'
    r'|r(?P<hashes>#{0,255})".*?"(?P=hashes)'
    r"|'\"'"  # A double quote character literal.
    r'|"(?:\\.|[^"\\])*"',
    re.MULTILINE | re.DOTALL,
)
BLOCK = re.compile(r"/\*|\*/")


def aliases(code):
    found = set()
    depth = pos = 0
    while match := (BLOCK if depth else TOKEN).search(code, pos):
        pos = match.end()
        if match[0] == "/*":
            depth += 1
        elif depth:
            depth -= 1
        elif match["path"]:
            found.add(match["path"])
    return found


def missing(expected, actual):
    gaps = []
    for api, required in expected.items():
        covered = actual[api]
        if api == "corporate":
            covered = covered | (actual["personal"] & SHARED)
        gaps.extend(f"{api} {path}" for path in sorted(required - covered))
    return gaps


def main():
    expected = {
        api: paths(json.loads((SPECS / f"{api}.json").read_text()))
        for api in ("personal", "corporate", "acquiring", "installment", "openbanking")
    }
    expected["business"] = paths(yaml.safe_load((SPECS / "corp-api.yaml").read_text()))
    # Portal routes added since the ReDoc spec have method--api--merchant--... slugs.
    portal = {
        "/" + "/".join(page.stem.split("--")[1:])
        for page in (SPECS / "acquiring-portal").rglob("*--api--*.txt")
    }
    if not portal:
        raise ValueError("missing acquiring portal routes, run scripts/spec-drift.py")
    expected["acquiring"].update(portal)
    actual = {}
    for api, required in expected.items():
        source = ROOT / "crates" / f"monobank-{api}" / "src"
        actual[api] = set().union(*(aliases(f.read_text()) for f in source.rglob("*.rs")))
        print(f"{api}: {len(required)} spec paths")
    gaps = missing(expected, actual)
    for gap in gaps:
        print(f"No wire path alias for {gap}", file=sys.stderr)
    return int(bool(gaps))


if __name__ == "__main__":
    sys.exit(main())

"""Check every published spec path against its SDK crate's rustdoc aliases.

Only a downloaded spec that still matches its pin in specs/checksums.json is checked.
A changed or unreachable spec is reported by the spec drift workflow, and must not
fail unrelated pull requests here. The acquiring portal routes are read from the
pinned page names and from the spec the portal ships in its JavaScript
(acquiring-portal.json, the newer acquiring spec); the portal's monobank section
(monobank-portal.json) is checked against personal.
"""

import hashlib
import json
from pathlib import Path
import re
import sys

import yaml

ROOT = Path(__file__).resolve().parents[1]
SPECS = ROOT / "specs"
# Corporate also documents these public calls. PublicClient serves both APIs.
SHARED = {"/bank/currency", "/bank/sync"}
# Spec paths the SDK leaves out on purpose: "<api> <path>": "<reason>".
EXCLUDED = {}
SPEC_FILES = {
    "business": "corp-api.yaml",
    **{api: f"{api}.json" for api in
       ("personal", "corporate", "acquiring", "installment", "openbanking")},
}
# More specs of the same APIs: "<file>": "<api>".
EXTRA_SPEC_FILES = {"acquiring-portal.json": "acquiring", "monobank-portal.json": "personal"}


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


def unchanged(name, data, pin):
    """Whether a downloaded spec is the pinned one, hashed as spec-drift.py does."""
    if name.endswith(".json"):
        data = json.dumps(json.loads(data), sort_keys=True, ensure_ascii=False).encode()
    return hashlib.sha256(data).hexdigest() == pin


def portal_routes(pins):
    # Portal routes added since the ReDoc spec have method--api--merchant--... slugs.
    routes = set()
    for name in pins:
        page = name.rsplit("/", 1)[-1]
        if name.startswith("acquiring-portal/") and "--api--" in page:
            routes.add("/" + "/".join(page.split("--")[1:]))
    if not routes:
        raise ValueError("no acquiring portal routes in specs/checksums.json")
    return routes


def missing(expected, actual, excluded=EXCLUDED):
    gaps = []
    for api, required in expected.items():
        covered = actual[api]
        if api == "corporate":
            covered = covered | (actual["personal"] & SHARED)
        gaps.extend(gap for path in sorted(required - covered)
                    if (gap := f"{api} {path}") not in excluded)
    return gaps


def main():
    pins = json.loads((SPECS / "checksums.json").read_text())
    expected = {"acquiring": portal_routes(pins)}
    sources = [*SPEC_FILES.items(), *((api, name) for name, api in EXTRA_SPEC_FILES.items())]
    for api, name in sources:
        file = SPECS / name
        pin = pins[name.rsplit(".", 1)[0]]["sha256"]
        data = file.read_bytes() if file.exists() else None
        if data is None or not unchanged(name, data, pin):
            # The ::warning:: prefix makes GitHub show this on the run's summary.
            print(f"::warning::{name} is not downloaded or differs from its pin, "
                  "its paths are not checked (see scripts/spec-drift.py)")
            continue
        spec = yaml.safe_load(data) if name.endswith(".yaml") else json.loads(data)
        expected.setdefault(api, set()).update(paths(spec))
    # Corporate is allowed to rely on personal, so read it even if personal is skipped.
    actual = {}
    for api in SPEC_FILES:
        source = ROOT / "crates" / f"monobank-{api}" / "src"
        actual[api] = set().union(*(aliases(f.read_text()) for f in source.rglob("*.rs")))
    for api, required in expected.items():
        print(f"{api}: {len(required)} spec paths")
    gaps = missing(expected, actual)
    for gap in gaps:
        print(f"No wire path alias for {gap}", file=sys.stderr)
    return int(bool(gaps))


if __name__ == "__main__":
    sys.exit(main())

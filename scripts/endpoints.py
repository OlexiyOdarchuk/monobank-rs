"""Check every published spec path against its SDK crate's rustdoc aliases.

Only a downloaded spec that still matches its pin in specs/checksums.json is checked.
A changed or unreachable spec is reported by the spec drift workflow, and must not
fail unrelated pull requests here. The acquiring portal routes are read from the
pinned page names and from the spec the portal ships in its JavaScript
(acquiring-portal.json, the newer acquiring spec); the portal's monobank section
(monobank-portal.json) is checked against personal.

It also checks that every link to a page of the portal's acquiring and chast sections
names a page pinned in specs/checksums.json, so a dead "Official docs" link fails here.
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


# Sections of the docs portal that spec-drift.py pins page by page: "<section>": "<group>".
PORTAL_SECTIONS = {"acquiring": "acquiring-portal", "chast": "chast-portal"}
# The section is a whole path segment (`acquiring-old` is not `acquiring`), and the rest
# runs to whitespace or a delimiter of Markdown or code, `%` escapes and non-ASCII
# included, so a page with such a name is checked as written.
PORTAL_LINK = re.compile(
    r"https?://(?:www\.)?monobank\.ua/api-docs/(?P<section>[a-z0-9-]+)(?![a-z0-9-])"
    r"(?P<path>[^\s()<>\[\]{}\"'`|,;]*)"
)
# Where the links to the official docs are: the crates (rustdoc, READMEs), the site, the
# skill, the plans, and the top-level documents.
DOC_DIRS = ("crates", "site/src/content", "skills", "plans")
DOC_FILES = ("README.md", "README.en.md", "AGENTS.md", "ARCHITECTURE.md", "site/llms.config.mjs")
DOC_SUFFIXES = {".rs", ".md", ".mdx"}


def dead_doc_links(pins, texts):
    """The links to a page of a pinned portal section that name no pinned page, as
    "<file>: <url>". `texts` maps a file name to its text."""
    pages = {section: {name.split("/", 1)[1] for name in pins if name.startswith(group + "/")}
             for section, group in PORTAL_SECTIONS.items()}
    dead = set()
    for file, text in texts.items():
        for link in PORTAL_LINK.finditer(text):
            section = link["section"]
            if section not in PORTAL_SECTIONS:
                continue
            if not pages[section]:
                raise ValueError(f"no {PORTAL_SECTIONS[section]} pages in specs/checksums.json")
            # A sentence may end right after a link.
            url = link[0].rstrip(".")
            path = link["path"].rstrip(".").split("#")[0].split("?")[0].strip("/")
            # The root's pin is named `index`; `.../chast/index` is no page of the portal.
            exists = "index" in pages[section] if not path else (
                path != "index" and path in pages[section])
            if not exists:
                dead.add(f"{file}: {url}")
    return sorted(dead)


def doc_texts():
    files = [f for folder in DOC_DIRS for f in sorted((ROOT / folder).rglob("*"))
             if f.suffix in DOC_SUFFIXES and f.is_file()]
    files += [ROOT / name for name in DOC_FILES if (ROOT / name).is_file()]
    return {str(f.relative_to(ROOT)): f.read_text(encoding="utf-8") for f in files}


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
    # Reads only the pinned page names in checksums.json, not the downloaded pages.
    dead = dead_doc_links(pins, doc_texts())
    for link in dead:
        print(f"No such page of the docs portal (not in specs/checksums.json): {link}", file=sys.stderr)
    return int(bool(gaps or dead))


if __name__ == "__main__":
    sys.exit(main())

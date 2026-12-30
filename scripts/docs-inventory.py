"""Lists what the SDK offers and where the documentation shows it.

    python3 scripts/docs-inventory.py > plans/docs-inventory.md

Three tables, from the code itself:

- every API call: a public function with a `#[doc(alias = "/path")]`, the wire path,
  and in the `endpoints!` lists each endpoint of the list. One row per client and name,
  with the forms it comes in (pure, async, blocking) and the HTTP method its docs name;
- every public module of each crate;
- every Cargo feature of each crate.

For each row it says which site pages (Ukrainian and English apart) name it, which
examples call it, and which files of the Agent Skill name it. A page also counts as
naming what the example regions it shows (`<Example example="crate/file#region" />`)
contain. A name counts when it looks like code: `name(`, `.name`, `::name` or
`` `name` ``, so a call named `statement` is not matched by the word in prose. Calls and
modules count only in texts about their API: a page under `guides/<api>/`, or a text
that names `monobank::<api>`, `monobank_<api>` or `<api>::`, so personal's `accounts`
does not count for corp-api's.
"""

from collections import defaultdict
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
CRATES = ROOT / "crates"
DOCS = ROOT / "site" / "src" / "content" / "docs"
SKILL = ROOT / "skills" / "monobank"
EXAMPLE_DIRS = [CRATES / "monobank" / "examples", CRATES / "monobank-laravel" / "examples"]

ALIAS = re.compile(r'^\s*#\[doc\(alias = "(/[^"]*)"\)\]')
FUNCTION = re.compile(r"^\s*(pub(?:\([^)]*\))? )?(?:const )?(?:async )?fn (\w+)")
ITEM = re.compile(r"^\s*(?:pub(?:\([^)]*\))? )?(?:struct|enum|const|static|type|trait|use|mod)\b")
SCOPE = re.compile(r"^(\s*)(?:pub(?:\([^)]*\))? )?(?:mod|impl)\b.*\{\s*$")
IMPL = re.compile(r"^\s*impl(?:<.*?>)?\s+(?:.*?\sfor\s+)?([\w:]+)")
LIST = re.compile(r"^(?:monobank_core::)?endpoints! \{")
LIST_CLIENT = re.compile(r"^\s*impl ([\w:]+) via \w+;")
REQUEST = re.compile(r"`(GET|POST|PUT|PATCH|DELETE) (?:https://[\w.-]+)?(/[^`?\s]*)")
MODULE = re.compile(r"^\s*pub mod (\w+)")
EXAMPLE_TAG = re.compile(r'<Example\s+example="([\w-]+)/([\w-]+)(?:#([\w-]+))?"')


def declarations(path):
    """(client, form, name, paths, docs) of every public function with a wire-path alias.

    A function outside a `impl` block is a pure form and has no client of its own.
    """
    scopes = []  # (indent, client or None for a module) of the blocks around the line
    listed = None  # inside `endpoints!`: the clients of its `impl` lines
    pending, docs = [], []
    for line in path.read_text(encoding="utf-8").splitlines():
        stripped = line.strip()
        if stripped.startswith("///"):
            docs.append(stripped)
            continue
        if match := ALIAS.match(line):
            pending.append(match.group(1))
            continue
        if LIST.match(line):
            listed = []
        elif listed is not None and line == "}":
            listed = None
        elif listed is not None and (match := LIST_CLIENT.match(line)):
            listed.append(match.group(1))
        elif match := FUNCTION.match(line):
            visibility, name = match.groups()
            if pending and visibility == "pub ":
                if listed:
                    client = listed[0].rsplit("::", 1)[-1]
                    for form in ["pure", "async", "blocking"][: 1 + len(listed)]:
                        yield client, form, name, pending, docs
                else:
                    owner = next((c for _, c in reversed(scopes) if c), None)
                    if owner is None:
                        yield None, "pure", name, pending, docs
                    else:
                        *modules, client = owner.split("::")
                        blocking = "blocking" in modules or path.stem == "blocking"
                        yield client, "blocking" if blocking else "async", name, pending, docs
            pending, docs = [], []
        elif SCOPE.match(line):
            indent = SCOPE.match(line).group(1)
            impl = IMPL.match(line)
            scopes.append((indent, impl.group(1) if impl else None))
            pending, docs = [], []
        elif ITEM.match(line):
            pending, docs = [], []
        elif scopes and line == f"{scopes[-1][0]}}}":
            scopes.pop()
            pending, docs = [], []
        elif stripped.endswith(("}", ";")):
            pending, docs = [], []


def requests(paths, docs):
    """Each wire path with the HTTP methods the docs name for it: `GET /a`."""

    def shape(path):
        return re.sub(r"\{[^}]*\}", "{}", path)

    mentioned = [match for line in docs for match in REQUEST.findall(line)]
    found = set()
    for path in paths:
        methods = {verb for verb, other in mentioned if shape(other) == shape(path)}
        found.update(f"{verb} {path}" for verb in methods)
        if not methods:
            found.add(path)
    return found


def calls(crate):
    """One entry per client and name: its forms and requests, in the order of the paths."""
    found = {}
    for file in sorted((crate / "src").rglob("*.rs")):
        for client, form, name, paths, docs in declarations(file):
            forms, paths_seen, docs_seen = found.setdefault((client, name), (set(), set(), []))
            forms.add(form)
            paths_seen.update(paths)
            docs_seen.extend(docs)
    # A pure function belongs to the clients that have a method of its name.
    for key in [key for key in found if key[0] is None]:
        forms, paths, docs = found.pop(key)
        clients = [other for other in found if other[1] == key[1] and other[0] is not None]
        for other in clients or [("calls", key[1])]:
            target = found.setdefault(other, (set(), set(), []))
            target[0].update(forms)
            target[1].update(paths)
            target[2].extend(docs)
    rows = [
        {
            "client": client,
            "name": name,
            "forms": [form for form in ("pure", "async", "blocking") if form in forms],
            "requests": sorted(requests(paths, docs), key=lambda r: (r.split()[-1], r)),
        }
        for (client, name), (forms, paths, docs) in found.items()
    ]
    return sorted(rows, key=lambda r: (r["client"], r["requests"][0].split()[-1], r["name"]))


def modules(crate):
    """Public modules, as `a::b` paths from the crate root."""
    found = []
    lib = crate / "src" / "lib.rs"
    for file in sorted((crate / "src").rglob("*.rs")):
        relative = file.relative_to(crate / "src").with_suffix("")
        parts = [] if file == lib else [p for p in relative.parts if p != "mod"]
        if file != lib and parts and not is_public_path(crate, parts):
            continue
        for line in file.read_text(encoding="utf-8").splitlines():
            # `__private` and the like are hidden plumbing for the SDK's own crates.
            if (match := MODULE.match(line)) and not match.group(1).startswith("__"):
                found.append("::".join([*parts, match.group(1)]))
    return sorted(set(found))


def is_public_path(crate, parts):
    """Whether each module on the way to `parts` is declared `pub mod`."""
    parent = crate / "src"
    for index, part in enumerate(parts):
        decl = parent / "lib.rs" if index == 0 else parent / "mod.rs"
        if index > 0 and not decl.exists():
            decl = parent.with_suffix(".rs")
        if not decl.exists() or not re.search(
            rf"^\s*pub mod {part}\b", decl.read_text(encoding="utf-8"), re.MULTILINE
        ):
            return False
        parent = parent / part
    return True


def features(crate):
    text = (crate / "Cargo.toml").read_text(encoding="utf-8")
    section = re.search(r"^\[features\]\n(.*?)(?=^\[|\Z)", text, re.MULTILINE | re.DOTALL)
    if not section:
        return []
    names = re.findall(r"^([\w-]+)\s*=", section.group(1), re.MULTILINE)
    return [name for name in names if name != "default" and not name.startswith("__")]


def regions(text):
    """`name -> code` of every `// region: name` block, nested ones too."""
    found, stack = {}, []
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("// region:"):
            stack.append((stripped.split(":", 1)[1].strip(), []))
        elif stripped == "// endregion" and stack:
            name, lines = stack.pop()
            found[name] = "\n".join(lines)
        else:
            for _, lines in stack:
                lines.append(line)
    return found


def page_text(page):
    """A page with the code of the example regions it shows."""
    text = page.read_text(encoding="utf-8")
    shown = []
    for crate, file, region in EXAMPLE_TAG.findall(text):
        source = CRATES / crate / "examples" / f"{file}.rs"
        if not source.exists():
            continue
        code = source.read_text(encoding="utf-8")
        shown.append(regions(code).get(region, "") if region else code)
    return "\n".join([text, *shown])


def pages(language):
    """Site pages of one language: `slug -> text`."""
    found = {}
    for page in sorted(DOCS.rglob("*.md*")):
        relative = page.relative_to(DOCS)
        english = relative.parts[0] == "en"
        if english != (language == "en"):
            continue
        slug = str(relative.with_suffix(""))
        found[slug.removeprefix("en/")] = page_text(page)
    return found


def names(name):
    escaped = re.escape(name)
    return re.compile(rf"(?:\.|::|`){escaped}\b|\b{escaped}\(|`{escaped}`")


def where(pattern, texts, api=None):
    return sorted(
        key
        for key, text in texts.items()
        if pattern.search(text) and (api is None or about(api, key, text))
    )


def about(api, key, text):
    """Whether a page, example or skill file is about `api`."""
    if key.startswith(f"guides/{api}/"):
        return True
    return any(mark in text for mark in (f"monobank::{api}", f"monobank_{api}", f"{api}::"))


def api_of(crate):
    """`personal` for `monobank-personal`; `None` for crates that are not one API."""
    name = crate.name.removeprefix("monobank-")
    apis = ("personal", "acquiring", "business", "corporate", "installment", "openbanking", "laravel")
    return name if name in apis else None


def cell(keys):
    return ", ".join(keys) if keys else "**none**"


def main():
    uk, en = pages("uk"), pages("en")
    examples = {
        f.stem: f.read_text(encoding="utf-8")
        for directory in EXAMPLE_DIRS
        for f in sorted(directory.glob("*.rs"))
    }
    skill = {
        str(f.relative_to(SKILL)): f.read_text(encoding="utf-8")
        for f in sorted(SKILL.rglob("*.md"))
    }
    crates = sorted(
        p for p in CRATES.iterdir() if (p / "Cargo.toml").exists() and p.name != "monobank"
    )
    out = [
        "# Documentation inventory",
        "",
        "Generated by `python3 scripts/docs-inventory.py`; do not edit by hand. A page",
        "counts when it names the item as code or shows an example region that does.",
        "",
        "## API calls",
        "",
    ]
    totals = defaultdict(lambda: [0, 0, 0])
    for crate in crates:
        rows = calls(crate)
        if not rows:
            continue
        out += [
            f"### {crate.name}",
            "",
            "| Call | Forms | Request | Page (uk) | Page (en) | Example | Skill |",
            "|---|---|---|---|---|---|---|",
        ]
        for row in rows:
            pattern = names(row["name"])
            api = api_of(crate)
            in_uk, in_en = where(pattern, uk, api), where(pattern, en, api)
            in_examples, in_skill = where(pattern, examples, api), where(pattern, skill, api)
            totals[crate.name][0] += 1
            totals[crate.name][1] += bool(in_uk or in_en)
            totals[crate.name][2] += bool(in_examples)
            out.append(
                f"| `{row['client']}::{row['name']}` | {', '.join(row['forms'])} | "
                f"`{'`, `'.join(row['requests'])}` | {cell(in_uk)} | "
                f"{cell(in_en)} | {cell(in_examples)} | {cell(in_skill)} |"
            )
        out.append("")
    out += [
        "### Totals",
        "",
        "| Crate | Calls | On a page | In an example |",
        "|---|---|---|---|",
        *(f"| {name} | {a} | {b} | {c} |" for name, (a, b, c) in sorted(totals.items())),
        "",
        "## Public modules",
        "",
        "| Crate | Module | Page (uk) | Page (en) | Example | Skill |",
        "|---|---|---|---|---|---|",
    ]
    for crate in crates:
        api = api_of(crate)
        for module in modules(crate):
            pattern = names(module.rsplit("::", 1)[-1])
            out.append(
                f"| {crate.name} | `{module}` | {cell(where(pattern, uk, api))} | "
                f"{cell(where(pattern, en, api))} | {cell(where(pattern, examples, api))} | "
                f"{cell(where(pattern, skill, api))} |"
            )
    out += [
        "",
        "## Features",
        "",
        "| Crate | Feature | Page (uk) | Page (en) | Skill |",
        "|---|---|---|---|---|",
    ]
    for crate in [*crates, CRATES / "monobank"]:
        for feature in features(crate):
            pattern = re.compile(rf'`{re.escape(feature)}`|"{re.escape(feature)}"')
            out.append(
                f"| {crate.name} | `{feature}` | {cell(where(pattern, uk))} | "
                f"{cell(where(pattern, en))} | {cell(where(pattern, skill))} |"
            )
    sys.stdout.write("\n".join(out) + "\n")


if __name__ == "__main__":
    main()

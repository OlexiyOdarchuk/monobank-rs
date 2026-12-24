"""Lists what the SDK offers and where the documentation shows it.

    python3 scripts/docs-inventory.py > plans/docs-inventory.md

Three tables, from the code itself:

- every API call: a public method with a `#[doc(alias = "/path")]`, the wire path;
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
FUNCTION = re.compile(r"^\s*pub (?:const )?(?:async )?fn (\w+)")
IMPL = re.compile(r"^impl(?:<[^>]*>)? (?:[\w:]+ for )?(\w+)")
MODULE = re.compile(r"^\s*pub mod (\w+)")
EXAMPLE_TAG = re.compile(r'<Example\s+example="([\w-]+)/([\w-]+)(?:#([\w-]+))?"')


def calls(crate):
    """(type, method, path) of every public method with a wire-path alias."""
    found = []
    for file in sorted((crate / "src").rglob("*.rs")):
        owner = None
        pending = []
        for line in file.read_text(encoding="utf-8").splitlines():
            if match := IMPL.match(line):
                owner = match.group(1)
            if match := ALIAS.match(line):
                pending.append(match.group(1))
                continue
            if match := FUNCTION.match(line):
                for path in pending:
                    found.append((owner or file.stem, match.group(1), path))
                pending = []
            elif pending and not line.strip().startswith(("#", "///", "//")):
                pending = []
    return found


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
            "| Call | Path | Page (uk) | Page (en) | Example | Skill |",
            "|---|---|---|---|---|---|",
        ]
        seen = set()
        for owner, method, path in rows:
            if (owner, method) in seen:
                continue
            seen.add((owner, method))
            paths = sorted({p for o, m, p in rows if (o, m) == (owner, method)})
            pattern = names(method)
            api = api_of(crate)
            in_uk, in_en = where(pattern, uk, api), where(pattern, en, api)
            in_examples, in_skill = where(pattern, examples, api), where(pattern, skill, api)
            totals[crate.name][0] += 1
            totals[crate.name][1] += bool(in_uk or in_en)
            totals[crate.name][2] += bool(in_examples)
            out.append(
                f"| `{owner}::{method}` | `{'`, `'.join(paths)}` | {cell(in_uk)} | "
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

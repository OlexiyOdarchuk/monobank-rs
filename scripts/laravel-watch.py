#!/usr/bin/env python3
"""Tell when laravel-rust moves to a new minor.

monobank-laravel's version follows laravel-rust's minor: 0.5.x works with laravel-rust 0.5.
Every 0.x minor of the framework may break the traits our types implement (0.2.0, 0.3.0 and
0.4.0 all did, within 17 days), so a new minor is work for this repository: port the
package, re-check the notes that name the tested version, and publish a new minor of ours
(plans/laravel.md, "Packaging"). A weekly CI job runs this script.

The script reads the line the package is on from crates/monobank-laravel/Cargo.toml, asks
crates.io for the stable, not yanked versions of laravel-rust, and finds the lines newer
than ours: a 0.N minor while laravel-rust is 0.x, a major from 1.0. Each gets one issue,
titled "laravel-rust <line> is out: check monobank-laravel", that links the new version's
docs/upgrade.md. An issue that exists, open or closed, is not opened again, so a new minor
costs one issue, not one a week.

Usage:  laravel-watch.py                    report what it finds; opens nothing (dry run)
        laravel-watch.py --open-issue       also open the issues (needs `gh` and GH_TOKEN)
        laravel-watch.py --crate-json FILE  read crates.io's answer from FILE, not the net
        laravel-watch.py --cargo-toml FILE  read the line from FILE, not the crate's

Exit status: 0 when it ran (a new minor is not a failure: the issue is the signal),
1 when it could not read an input or reach crates.io or `gh`.

The weekly run and a manual run with `open_issue` open the issues; a pull request and a manual
run without it only report.
"""
import argparse
import http.client
import json
import pathlib
import re
import subprocess
import sys
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
CARGO_TOML = ROOT / "crates" / "monobank-laravel" / "Cargo.toml"
CRATE_URL = "https://crates.io/api/v1/crates/laravel-rust"
# crates.io refuses a client with no User-Agent that says who it is.
UA = "monobank-rs laravel-watch (+https://github.com/OlexiyOdarchuk/monobank-rs)"
LABEL = "crate: laravel"
# `[0-9]` and `fullmatch`: `\d` takes other alphabets' digits and `$` a trailing newline.
STABLE = re.compile(r"([0-9]+)\.([0-9]+)\.([0-9]+)")
DATE = re.compile(r"[0-9]{4}-[0-9]{2}-[0-9]{2}")
# The answer is a few tens of kilobytes; more than this is not the answer asked for.
MAX_ANSWER_BYTES = 5 * 1024 * 1024
TIMEOUT_SECONDS = 60


def line_of(version):
    """The breaking line of a version: (0, minor) while the major is 0, else (major,)."""
    major, minor = version[0], version[1]
    return (0, minor) if major == 0 else (major,)


def name_of(line):
    return ".".join(str(part) for part in line)


def pinned_line(cargo_toml):
    """The line our `laravel-rust = { version = "0.5", ... }` dependency is on."""
    text = cargo_toml.read_text(encoding="utf-8")
    match = re.search(r'^laravel-rust\s*=\s*\{[^}]*\bversion\s*=\s*"([^"]+)"', text, re.M)
    if not match:
        raise ValueError(f"no `laravel-rust = {{ version = \"..\" }}` dependency in {cargo_toml}")
    parts = re.match(r"^(\d+)\.(\d+)", match.group(1))
    if not parts:
        raise ValueError(f"cannot read the version requirement {match.group(1)!r}")
    return line_of((int(parts.group(1)), int(parts.group(2))))


def stable_versions(answer):
    """(version tuple, created_at) of every stable, not yanked version in crates.io's answer."""
    found = []
    for entry in answer["versions"]:
        match = STABLE.fullmatch(entry["num"])
        if match and not entry.get("yanked", False):
            found.append((tuple(int(part) for part in match.groups()), entry.get("created_at", "")))
    return found


def newer_lines(versions, pinned):
    """For each line newer than `pinned`, oldest first: (line, newest version, its date)."""
    best = {}
    for version, created in versions:
        line = line_of(version)
        if line > pinned and (line not in best or version > best[line][0]):
            best[line] = (version, created)
    return [(line, *best[line]) for line in sorted(best)]


def date_of(created):
    """The day in crates.io's `created_at`. Anything else is not repeated: it goes into an issue."""
    match = DATE.match(created) if isinstance(created, str) else None
    return match.group(0) if match else "date unknown"


def title(line):
    return f"laravel-rust {name_of(line)} is out: check monobank-laravel"


def body(line, version, created, pinned):
    new = name_of(version)
    return (
        f"The weekly check found laravel-rust {new} on crates.io"
        f" ({date_of(created)}), a new {'minor' if line[0] == 0 else 'major'}."
        f" monobank-laravel is on laravel-rust {name_of(pinned)}, and each new line of the"
        " framework may break the traits our types implement.\n\n"
        f"What changed: [docs/upgrade.md of {new}](https://docs.rs/crate/laravel-rust/{new}/source/docs/upgrade.md).\n\n"
        "To do:\n\n"
        "- [ ] Read the upgrade guide; port `crates/monobank-laravel` (provider, config, webhook routes, events).\n"
        f"- [ ] Raise `laravel-rust` in `crates/monobank-laravel/Cargo.toml` to \"{name_of(line)}\","
        f" and the crate's own version to {name_of(line)}.0 (its minor follows the framework's).\n"
        "- [ ] `cargo test -p monobank-laravel --all-features --locked`, and the same with `--no-default-features`.\n"
        "- [ ] Re-check what the docs say about the tested version: `ARCHITECTURE.md` (\"Fitting into applications and"
        " frameworks\"), `plans/laravel.md`, both READMEs of the crate, the guide on the site"
        " (`guides/laravel/monobank-laravel`, both languages), the by-hand handlers in the receivers' docs"
        " (`tests/manual_pattern.rs` runs them), `skills/monobank`.\n"
        "- [ ] Update the version named in those places.\n"
    )


def fetch(url):
    request = urllib.request.Request(url, headers={"User-Agent": UA})
    with urllib.request.urlopen(request, timeout=TIMEOUT_SECONDS) as response:
        answer = response.read(MAX_ANSWER_BYTES + 1)
    if len(answer) > MAX_ANSWER_BYTES:
        raise ValueError(f"crates.io's answer is larger than {MAX_ANSWER_BYTES} bytes")
    return json.loads(answer)


def issue_exists(issue_title):
    """Whether an issue, open or closed, has exactly this title."""
    out = subprocess.run(
        ["gh", "issue", "list", "--state", "all", "--limit", "50",
         "--search", f'"{issue_title}" in:title', "--json", "title", "--jq", ".[].title"],
        check=True, capture_output=True, text=True, timeout=TIMEOUT_SECONDS,
    ).stdout
    return issue_title in out.splitlines()


def open_issue(issue_title, issue_body):
    subprocess.run(
        ["gh", "issue", "create", "--title", issue_title, "--label", LABEL, "--body-file", "-"],
        input=issue_body, check=True, capture_output=True, text=True, timeout=TIMEOUT_SECONDS,
    )


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("--open-issue", action="store_true", help="open the issues, not only report")
    parser.add_argument("--crate-json", type=pathlib.Path, help="crates.io's answer, from a file")
    parser.add_argument("--cargo-toml", type=pathlib.Path, default=CARGO_TOML)
    args = parser.parse_args(argv)

    try:
        pinned = pinned_line(args.cargo_toml)
        answer = json.loads(args.crate_json.read_text(encoding="utf-8")) if args.crate_json else fetch(CRATE_URL)
        versions = stable_versions(answer)
    except (urllib.error.URLError, TimeoutError, ConnectionError, http.client.HTTPException) as error:
        # Before `OSError`, which most of these are.
        print(f"laravel-watch: cannot reach crates.io: {error}", file=sys.stderr)
        return 1
    except (OSError, ValueError, KeyError, TypeError) as error:
        print(f"laravel-watch: cannot read the input: {error}", file=sys.stderr)
        return 1
    if not versions:
        print("laravel-watch: crates.io lists no stable version of laravel-rust", file=sys.stderr)
        return 1

    newest, created = max(versions)
    print(f"monobank-laravel is on laravel-rust {name_of(pinned)}.")
    print(f"crates.io: {len(versions)} stable versions, the newest is {name_of(newest)} ({date_of(created)}).")
    found = newer_lines(versions, pinned)
    if not found:
        print("Up to date: nothing to open.")
        return 0

    for line, version, when in found:
        issue_title = title(line)
        print(f"New {'minor' if line[0] == 0 else 'major'}: {name_of(line)} (newest {name_of(version)}, {date_of(when)}).")
        if not args.open_issue:
            print(f'Dry run: would open "{issue_title}". Nothing opened.')
            continue
        try:
            if issue_exists(issue_title):
                print(f'An issue "{issue_title}" exists already: not opened again.')
            else:
                open_issue(issue_title, body(line, version, when, pinned))
                print(f'Opened "{issue_title}".')
        except (OSError, subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
            detail = getattr(error, "stderr", "") or error
            print(f"laravel-watch: `gh` failed: {detail}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

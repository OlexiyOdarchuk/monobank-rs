#!/usr/bin/env python3
"""Check which crates the public API of each published crate names.

A type of another crate in a public signature makes that crate's version part of ours:
its breaking release is ours too. ARCHITECTURE.md ("Public dependencies") lists the
crates that may appear and why; everything else (reqwest above all, which is 0.x) must
stay inside. Hidden items (`#[doc(hidden)]`) are not public API and are not read.

For each crate it builds rustdoc's JSON (nightly: the format is unstable) with every
feature except the versioned `reqwest-*` and `k256-*` ones, which exist to expose a
reqwest client or a k256 key on purpose, and reads every path the public items name:
types in signatures, trait bounds, trait impls, re-exports. A crate not in ALLOWED fails the check.

Usage:  public-deps.py [--toolchain nightly-YYYY-MM-DD] [--list]
        --list prints every crate each public API names, allowed or not.
Needs:  the nightly toolchain (`rustup toolchain install nightly`). The target directory
        is the one cargo uses (CARGO_TARGET_DIR, `.cargo/config.toml`).
"""
import argparse
import json
import pathlib
import subprocess
import sys

# The crates a public signature may name, by the name rustdoc uses (underscores).
# The `monobank*` crates are ours. Keep it in step with ARCHITECTURE.md.
ALLOWED = {
    "std", "core", "alloc",
    "http",          # HeaderMap, StatusCode, Method: http 1.x
    "bytes",         # Bytes: bytes 1.x
    "serde",         # Serialize/Deserialize of the models: serde 1.x
    "serde_json",    # Value in a few models: serde_json 1.x
    "jiff",          # Timestamp, civil::Date: jiff 1.x
    "futures_core",  # Stream of the paginators: futures-core 0.3, see ARCHITECTURE.md
    "axum",          # Router, only with the axum feature
    "axum_core",     # IntoResponse (axum re-exports it), only with the axum feature
    # Resource, Route, ResponseError, only with the actix-web feature. actix-web 4 is on
    # http 0.2, and rustdoc names that crate "http" too, so the "http" entry above lets
    # its StatusCode through: see ARCHITECTURE.md ("Public dependencies").
    "actix_web",
}

# Versioned features that expose a 0.x crate on purpose (`reqwest-0_13`, `k256-0_14`):
# the user asks for that crate's version by name. The check runs without them.
VERSIONED_FEATURES = ("reqwest-", "k256-", "embedded-tls-")

# Crates one of our crates may name on top of ALLOWED. monobank-laravel is a package for
# laravel-rust (`laravel`): its traits and types are its API, and its version follows
# laravel-rust's minor (crates/monobank-laravel/Cargo.toml).
ALLOWED_IN = {
    "monobank-laravel": {"laravel"},
    "monobank-embassy": {"embedded_io", "embedded_io_async", "embassy_time"},
}

ROOT = pathlib.Path(__file__).resolve().parent.parent

# Paths the public API must name: if the walk finds none of them, the JSON format has
# changed under the script and a pass would mean nothing.
SANITY = {"monobank-core": "http", "monobank-personal": "jiff"}


def metadata():
    return json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--no-deps", "--locked"], cwd=ROOT))


def published_crates(meta):
    for package in meta["packages"]:
        if package.get("publish") == []:
            continue
        yield package["name"], sorted(
            f for f in package["features"] if not f.startswith(VERSIONED_FEATURES))


def rustdoc_json(toolchain, crate, features, target):
    command = [
        "cargo", f"+{toolchain}", "rustdoc", "-p", crate, "--lib", "--locked", "-q",
    ]
    if features:
        command += ["--features", ",".join(features)]
    command += ["--", "-Z", "unstable-options", "--output-format", "json"]
    subprocess.run(command, cwd=ROOT, check=True)
    doc = json.loads((target / "doc" / f"{crate.replace('-', '_')}.json").read_text())
    for key in ("format_version", "index", "paths", "external_crates"):
        if key not in doc:
            sys.exit(f"{crate}: rustdoc JSON has no {key!r}; the format changed, update the script")
    return doc


def named_paths(node):
    """Every path a public item names: `{"path": "...", "id": ..}` objects."""
    if isinstance(node, dict):
        if isinstance(node.get("path"), str) and "id" in node:
            yield node["path"], node["id"]
        for value in node.values():
            yield from named_paths(value)
    elif isinstance(node, list):
        for value in node:
            yield from named_paths(value)


def foreign_crates(doc):
    """(crate, what) for each crate the public items name, besides the crate itself."""
    crates = {int(k): v["name"] for k, v in doc["external_crates"].items()}
    # serde 1.0.220 moved its traits into serde_core and re-exports them: one crate.
    crates = {k: "serde" if v == "serde_core" else v for k, v in crates.items()}
    local = 0

    def crate_id_of(item_id):
        summary = doc["paths"].get(str(item_id))
        if summary is not None:
            return summary["crate_id"]
        item = doc["index"].get(str(item_id))
        return item["crate_id"] if item else None

    # Blanket impls (`impl<T: ..> Trait for T`) of every crate in scope are listed for
    # every type; they come from the dependencies, not from a signature of ours.
    skipped = set()
    for item_id, item in doc["index"].items():
        impl = item["inner"].get("impl") if isinstance(item["inner"], dict) else None
        if impl is not None and (impl.get("blanket_impl") or impl.get("is_synthetic")):
            skipped.add(item_id)
            skipped.update(str(i) for i in impl.get("items", []))

    found = set()
    for item_id, item in doc["index"].items():
        if item_id in skipped:
            continue
        owner = item.get("name") or "<impl>"
        inner = item["inner"]
        use = inner.get("use") if isinstance(inner, dict) else None
        if use is not None:
            crate = crate_id_of(use["id"]) if use.get("id") is not None else None
            if crate is None:
                # Not documented here: the first segment of the source names the crate.
                found.add((use["source"].split("::")[0], f"pub use {use['source']}"))
            elif crate != local:
                found.add((crates.get(crate), f"pub use {use['source']}"))
        if item["crate_id"] != local:
            # An item of another crate that is inlined (a re-export): its own crate.
            found.add((crates.get(item["crate_id"]), f"re-exported {owner}"))
        for path, target in named_paths(inner):
            crate = crate_id_of(target)
            if crate is not None and crate != local:
                found.add((crates.get(crate), f"{owner}: {path}"))
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--toolchain", default="nightly")
    parser.add_argument("--list", action="store_true")
    args = parser.parse_args()
    failed = False
    meta = metadata()
    # cargo's own answer: CARGO_TARGET_DIR, `.cargo/config.toml` or `target`.
    target = pathlib.Path(meta["target_directory"])
    for crate, features in published_crates(meta):
        doc = rustdoc_json(args.toolchain, crate, features, target)
        found = foreign_crates(doc)
        must = SANITY.get(crate)
        if must is not None and must not in {name for name, _ in found}:
            print(f"{crate}: the public API should name {must!r} and the walk found none: "
                  "the rustdoc JSON format may have changed")
            failed = True
        if args.list:
            names = sorted({name for name, _ in found} - {None})
            print(f"{crate}: {', '.join(names)}")
        bad = sorted(
            (name, what) for name, what in found
            if name is not None
            and name not in ALLOWED | ALLOWED_IN.get(crate, set())
            and not name.startswith("monobank"))
        if bad:
            failed = True
            print(f"{crate}: the public API names crates outside the allowed list:")
            for name, what in bad:
                print(f"  {name:<14} {what}")
        else:
            print(f"{crate}: ok")
    if failed:
        print("\nKeep these types inside, or argue for the crate in ARCHITECTURE.md "
              "(\"Public dependencies\") and add it to ALLOWED.")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())

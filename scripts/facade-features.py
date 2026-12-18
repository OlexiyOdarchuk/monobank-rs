#!/usr/bin/env python3
"""Check the doc tests and the docs of the `monobank` facade under each feature set.

The facade is the one crate whose modules come and go with its features, so a doc test or
an intra-doc link that names `monobank::personal` breaks the build of everyone who turns
`personal` off, and the workspace-wide `--all-features` runs never see it. For each of
these feature sets it runs `cargo test --doc` and `cargo doc --no-deps`:

  - the default features (what `cargo add monobank` gives);
  - no features at all (`--no-default-features`);
  - each feature of the facade on its own, with the defaults off.

The features are read from the manifest (`cargo metadata`), so a new one is covered
without touching this file. Warnings are errors (RUSTDOCFLAGS, unless you set it).

Usage:  facade-features.py
Needs:  cargo. Every feature set builds the facade (and so the API crates it turns on)
        again, so a run takes a few minutes the first time; the target directory is the
        one cargo uses (CARGO_TARGET_DIR, `.cargo/config.toml`).
"""
import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def facade_features():
    out = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"],
        cwd=ROOT,
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    package = next(p for p in json.loads(out)["packages"] if p["name"] == "monobank")
    return sorted(f for f in package["features"] if f != "default")


def main():
    # (label, cargo flags)
    sets = [("default features", []), ("no features", ["--no-default-features"])]
    for feature in facade_features():
        sets.append((f"only {feature}", ["--no-default-features", "--features", feature]))

    env = dict(os.environ)
    env.setdefault("RUSTDOCFLAGS", "-D warnings")

    failed = []
    for label, flags in sets:
        for step in (["test", "--doc"], ["doc", "--no-deps"]):
            cmd = ["cargo", *step, "-p", "monobank", "--locked", *flags]
            print(f"\n== {label}: {' '.join(cmd)}", flush=True)
            if subprocess.run(cmd, cwd=ROOT, env=env).returncode != 0:
                failed.append(f"{label}: cargo {' '.join(step)}")

    if failed:
        print("\nFailed:", *failed, sep="\n  ", file=sys.stderr)
        return 1
    print(f"\nAll {len(sets)} feature sets pass.")
    return 0


if __name__ == "__main__":
    sys.exit(main())

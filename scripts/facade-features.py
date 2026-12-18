#!/usr/bin/env python3
"""Check the doc tests and the docs of the `monobank` facade under each feature set.

The facade is the one crate whose modules come and go with its features, so a doc test or
an intra-doc link that names `monobank::personal` breaks the build of everyone who turns
`personal` off, and the workspace-wide `--all-features` runs never see it. For each of
these feature sets it runs `cargo test --doc` and `cargo doc --no-deps`:

  - the default features (what `cargo add monobank` gives);
  - no features at all (`--no-default-features`);
  - each feature of the facade on its own, with the defaults off;
  - the defaults plus each other feature (`cargo add monobank --features X`);
  - every feature (`--all-features`), the only set in which an example that needs two
    optional features at once, such as the acquiring webhook (`acquiring` and `axum`),
    is compiled rather than left out.

The features are read from the manifest (`cargo metadata`), so a new one is covered
without touching this file. Warnings are errors: `-D warnings` is added to RUSTDOCFLAGS.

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
    """The facade's default features and its other features, from the manifest."""
    metadata = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    if metadata.returncode != 0:
        sys.exit(f"cargo metadata failed:\n{metadata.stderr}")
    package = next(
        p for p in json.loads(metadata.stdout)["packages"] if p["name"] == "monobank"
    )
    features = package["features"]
    defaults = sorted(features["default"])
    return defaults, sorted(f for f in features if f != "default")


def main():
    defaults, features = facade_features()
    # (label, cargo flags)
    sets = [
        ("default features", []),
        ("no features", ["--no-default-features"]),
        ("all features", ["--all-features"]),
    ]
    for feature in features:
        sets.append((f"only {feature}", ["--no-default-features", "--features", feature]))
        if feature not in defaults:
            sets.append((f"defaults and {feature}", ["--features", feature]))

    # Keep what the caller set (flags for a linker or a sysroot, say) and add the one
    # this check is for: `setdefault` would leave an empty or unrelated value as it is.
    env = dict(os.environ)
    env["RUSTDOCFLAGS"] = f"{env.get('RUSTDOCFLAGS', '')} -D warnings".strip()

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

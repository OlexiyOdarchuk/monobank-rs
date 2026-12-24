#!/usr/bin/env python3
"""Check the doc tests and the docs of a crate under each of its feature sets.

Two crates have items that exist only with their features. In the facade, `monobank`, a
doc test or an intra-doc link that names `monobank::personal` breaks the build of everyone
who turns `personal` off; in `monobank-laravel`, the events, routes and receivers of an API
exist only with its feature. The workspace-wide `--all-features` runs never see such a
break. For each of these feature sets the script runs `cargo test --doc` and
`cargo doc --no-deps` on the crate:

  - the default features (what `cargo add <crate>` gives);
  - no features at all (`--no-default-features`);
  - each feature of the crate on its own, with the defaults off;
  - the defaults plus each other feature (`cargo add <crate> --features X`);
  - every feature (`--all-features`), the only set in which an example that needs two
    optional features at once, such as the acquiring webhook (`acquiring` and `axum`),
    is compiled rather than left out.

The features are read from the manifest (`cargo metadata`), so a new one is covered
without touching this file. Warnings are errors: `-D warnings` is added to RUSTDOCFLAGS.

Usage:  facade-features.py [monobank | monobank-laravel]     (default: monobank)
Needs:  cargo. Every feature set builds the crate (and so the API crates it turns on)
        again, so a run takes a few minutes the first time; the target directory is the
        one cargo uses (CARGO_TARGET_DIR, `.cargo/config.toml`).
"""
import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


CRATES = ("monobank", "monobank-laravel")


def crate_features(crate):
    """The crate's default features and its other features, from the manifest."""
    metadata = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1", "--locked"],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    if metadata.returncode != 0:
        sys.exit(f"cargo metadata failed:\n{metadata.stderr}")
    package = next(
        p for p in json.loads(metadata.stdout)["packages"] if p["name"] == crate
    )
    features = package["features"]
    defaults = sorted(features["default"])
    return defaults, sorted(f for f in features if f != "default")


def main(argv):
    if len(argv) > 1 or (argv and argv[0] not in CRATES):
        sys.exit(f"usage: facade-features.py [{' | '.join(CRATES)}]")
    crate = argv[0] if argv else "monobank"
    defaults, features = crate_features(crate)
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
            cmd = ["cargo", *step, "-p", crate, "--locked", *flags]
            print(f"\n== {label}: {' '.join(cmd)}", flush=True)
            if subprocess.run(cmd, cwd=ROOT, env=env).returncode != 0:
                failed.append(f"{label}: cargo {' '.join(step)}")

    if failed:
        print("\nFailed:", *failed, sep="\n  ", file=sys.stderr)
        return 1
    print(f"\nAll {len(sets)} feature sets of {crate} pass.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

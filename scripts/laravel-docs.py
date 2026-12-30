"""Sync Laravel install examples and tested versions from the workspace root."""
import argparse
from pathlib import Path
import re
import tomllib


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="report stale files without writing")
    args = parser.parse_args()
    crate = Path("crates/monobank-laravel")
    package = tomllib.loads((crate / "Cargo.toml").read_text())["package"]
    minor = package["version"].rsplit(".", 1)[0]
    packages = tomllib.loads(Path("Cargo.lock").read_text())["package"]
    versions = [p["version"] for p in packages if p["name"] == "laravel-rust"]
    if len(versions) != 1 or versions[0].rsplit(".", 1)[0] != minor:
        raise SystemExit(f"Expected one laravel-rust {minor}.x in Cargo.lock. Check the upgrade first.")

    # Only current guides and receiver docs. Release notes and migration history stay fixed.
    paths = [
        *crate.glob("README*.md"),
        crate / "src/lib.rs",
        *Path("site/src/content/docs").glob("**/guides/laravel/*.mdx"),
        *Path("crates").glob("monobank-*/src/webhook/mod.rs"),
        Path("crates/monobank-installment/src/webhook.rs"),
    ]
    stale = False
    for path in paths:
        if not path.exists():
            continue
        old = path.read_text(encoding="utf-8")
        new = re.sub(r'(?<=monobank-laravel = { version = ")\d+\.\d+(?=")', minor, old)
        # A "since" note records history even when it shares a page with the tested version.
        new = re.sub(
            r'((?:checked with|перевірено з)\s+`laravel-rust` )\d+\.\d+\.\d+\b',
            rf'\g<1>{versions[0]}', new, flags=re.IGNORECASE,
        )
        if old != new:
            print(path)
            stale = True
            if not args.check:
                path.write_text(new, encoding="utf-8")
    if stale and args.check:
        raise SystemExit("Run python3 scripts/laravel-docs.py to update the files above.")


if __name__ == "__main__":
    main()

"""Merge .changelog/*.md into CHANGELOG.md for a stable SDK release."""

from datetime import date
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]


def combine(log, version, fragments, released):
    if not re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", version):
        raise ValueError("expected a stable version such as 1.0.0")
    heading = f"## [{version}]"
    if heading in log:
        raise ValueError(f"{version} already has a changelog entry")
    marker = "## [Unreleased]\n"
    if log.splitlines(keepends=True).count(marker) != 1:
        raise ValueError("expected one Unreleased heading")
    if not fragments or any(not text.strip() for text in fragments):
        raise ValueError("expected nonempty changelog fragments")
    return log.replace(marker, marker + "\n" + f"{heading} - {released.isoformat()}" + "\n\n"
                       + "\n\n".join(text.strip() for text in fragments) + "\n")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: python3 scripts/changelog.py VERSION")
    files = sorted((ROOT / ".changelog").glob("*.md"))
    log = ROOT / "CHANGELOG.md"
    result = combine(log.read_text(), sys.argv[1], [f.read_text() for f in files], date.today())
    log.write_text(result)

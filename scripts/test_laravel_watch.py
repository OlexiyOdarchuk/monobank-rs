"""Tests of laravel-watch.py, run in CI: `python3 -m unittest scripts/test_laravel_watch.py`.

The script runs as a program, as CI runs it. crates.io's answer comes from a file, and
`gh` is a fake that records what it was asked, so nothing goes to the network and no
issue is opened.
"""
import importlib.util
import json
import os
import pathlib
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parent / "laravel-watch.py"
CARGO = '[dependencies]\nlaravel-rust = { version = "0.4", default-features = false }\n'
# `gh issue list` answers with the titles in $FAKE_GH_EXISTING (one per line), and
# `gh issue create` appends its title to $FAKE_GH_LOG.
FAKE_GH = """#!/bin/sh
case "$1 $2" in
  "issue list") printf '%s' "$FAKE_GH_EXISTING" ;;
  "issue create") shift 2; while [ $# -gt 0 ]; do
      if [ "$1" = "--title" ]; then echo "$2" >> "$FAKE_GH_LOG"; fi; shift; done; cat > /dev/null ;;
  *) exit 2 ;;
esac
"""


def versions(*nums):
    """A crates.io answer; a leading `-` marks a yanked version."""
    return {
        "versions": [
            {"num": n.lstrip("-"), "yanked": n.startswith("-"), "created_at": "2026-12-16T16:08:36Z"}
            for n in nums
        ]
    }


class Run:
    def __init__(self, test, answer, *flags, cargo=CARGO, existing=""):
        self.dir = pathlib.Path(tempfile.mkdtemp())
        test.addCleanup(lambda: shutil.rmtree(self.dir, ignore_errors=True))
        (self.dir / "crate.json").write_text(json.dumps(answer) if not isinstance(answer, str) else answer)
        (self.dir / "Cargo.toml").write_text(cargo)
        gh = self.dir / "gh"
        gh.write_text(FAKE_GH)
        gh.chmod(gh.stat().st_mode | stat.S_IEXEC)
        self.log = self.dir / "gh.log"
        env = dict(os.environ, PATH=f"{self.dir}{os.pathsep}{os.environ['PATH']}",
                   FAKE_GH_EXISTING=existing, FAKE_GH_LOG=str(self.log))
        done = subprocess.run(
            [sys.executable, str(SCRIPT), "--crate-json", str(self.dir / "crate.json"),
             "--cargo-toml", str(self.dir / "Cargo.toml"), *flags],
            capture_output=True, text=True, env=env,
        )
        self.code, self.out, self.err = done.returncode, done.stdout, done.stderr

    def opened(self):
        return self.log.read_text().splitlines() if self.log.exists() else []


class LaravelWatch(unittest.TestCase):
    def test_finds_the_current_minor_and_opens_nothing(self):
        run = Run(self, versions("0.4.0", "0.3.0", "0.2.0", "0.1.6"), "--open-issue")
        self.assertEqual(run.code, 0, run.err)
        self.assertIn("on laravel-rust 0.4", run.out)
        self.assertIn("the newest is 0.4.0", run.out)
        self.assertIn("Up to date", run.out)
        self.assertEqual(run.opened(), [])

    def test_a_patch_is_not_a_new_minor(self):
        run = Run(self, versions("0.4.3", "0.4.0"), "--open-issue")
        self.assertIn("Up to date", run.out)
        self.assertEqual(run.opened(), [])

    def test_a_yanked_or_pre_release_version_does_not_count(self):
        run = Run(self, versions("0.4.0", "-0.5.0", "0.5.0-rc.1", "0.6.0-beta.2"), "--open-issue")
        self.assertIn("Up to date", run.out)
        self.assertEqual(run.opened(), [])

    def test_a_new_minor_in_dry_run_is_reported_and_nothing_is_opened(self):
        run = Run(self, versions("0.5.1", "0.5.0", "0.4.0"))
        self.assertEqual(run.code, 0, run.err)
        self.assertIn("New minor: 0.5 (newest 0.5.1", run.out)
        self.assertIn('would open "laravel-rust 0.5 is out: check monobank-laravel"', run.out)
        self.assertIn("Nothing opened", run.out)
        self.assertEqual(run.opened(), [])

    def test_a_new_minor_opens_one_issue(self):
        run = Run(self, versions("0.5.1", "0.5.0", "0.4.0"), "--open-issue")
        self.assertEqual(run.code, 0, run.err)
        self.assertEqual(run.opened(), ["laravel-rust 0.5 is out: check monobank-laravel"])

    def test_an_existing_issue_is_not_opened_again(self):
        title = "laravel-rust 0.5 is out: check monobank-laravel"
        run = Run(self, versions("0.5.0", "0.4.0"), "--open-issue", existing=title + "\n")
        self.assertIn("exists already", run.out)
        self.assertEqual(run.opened(), [])

    def test_each_missed_minor_gets_its_issue_oldest_first(self):
        run = Run(self, versions("0.6.0", "0.5.2", "0.5.0", "0.4.0"), "--open-issue")
        self.assertEqual(
            run.opened(),
            ["laravel-rust 0.5 is out: check monobank-laravel", "laravel-rust 0.6 is out: check monobank-laravel"],
        )

    def test_a_major_after_1_0_is_the_line(self):
        run = Run(self, versions("1.4.0", "1.0.0", "0.4.0"), "--open-issue", cargo=CARGO.replace('"0.4"', '"1.0"'))
        self.assertIn("on laravel-rust 1", run.out)
        self.assertEqual(run.opened(), [])
        run = Run(self, versions("2.0.0", "1.4.0"), "--open-issue", cargo=CARGO.replace('"0.4"', '"1.0"'))
        self.assertEqual(run.opened(), ["laravel-rust 2 is out: check monobank-laravel"])

    def test_the_issue_links_the_upgrade_guide_of_the_new_version(self):
        spec = importlib.util.spec_from_file_location("laravel_watch", SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        text = module.body((0, 5), (0, 5, 0), "2026-12-30T00:00:00Z", (0, 4))
        self.assertIn("https://docs.rs/crate/laravel-rust/0.5.0/source/docs/upgrade.md", text)

    def test_a_broken_input_is_an_error_not_a_pass(self):
        run = Run(self, "not json")
        self.assertEqual(run.code, 1)
        self.assertIn("cannot read the input", run.err)
        run = Run(self, versions("0.4.0"), cargo="[dependencies]\n")
        self.assertEqual(run.code, 1)
        self.assertIn("no `laravel-rust", run.err)
        run = Run(self, {"versions": []})
        self.assertEqual(run.code, 1)


if __name__ == "__main__":
    unittest.main()

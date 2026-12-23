"""Tests of laravel-watch.py, run in CI: `python3 -m unittest scripts/test_laravel_watch.py`.

The script runs as a program, as CI runs it. crates.io's answer comes from a file, and
`gh` is a fake that records what it was asked, so nothing goes to the network and no
issue is opened.
"""
import contextlib
import http.client
import importlib.util
import io
import json
import os
import pathlib
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
import urllib.error
from unittest import mock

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


def load():
    """The script as a module, for what a fake program on PATH cannot do."""
    spec = importlib.util.spec_from_file_location("laravel_watch", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def call(module, *args):
    """Runs `main` and returns (status, stdout, stderr)."""
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = module.main(list(args))
    return code, out.getvalue(), err.getvalue()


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
        module = load()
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

    def test_only_a_date_from_crates_io_goes_into_the_issue(self):
        module = load()
        good = module.body((0, 5), (0, 5, 0), "2026-12-30T00:00:00Z", (0, 4))
        self.assertIn("(2026-12-30)", good)
        for created in ["", "@someone [x](http://e.example)", "26-12-30", None, 20261230]:
            text = module.body((0, 5), (0, 5, 0), created, (0, 4))
            self.assertIn("(date unknown)", text, repr(created))
            self.assertNotIn("@someone", text)

    def test_only_plain_ascii_versions_are_stable(self):
        for num in ["0.5.0\n", "\u0660.\u0665.\u0660", "0.5.0+build", " 0.5.0"]:
            run = Run(self, versions("0.4.0", num), "--open-issue")
            self.assertIn("Up to date", run.out, repr(num))

    def test_a_network_failure_says_crates_io_was_not_reached(self):
        module = load()
        for error in [urllib.error.URLError("no route"), TimeoutError("timed out"),
                      ConnectionResetError("reset"), http.client.IncompleteRead(b"")]:
            with mock.patch.object(module.urllib.request, "urlopen", side_effect=error):
                code, _, err = call(module)
            self.assertEqual(code, 1, repr(error))
            self.assertIn("cannot reach crates.io", err, repr(error))

    def test_an_answer_over_the_size_cap_is_refused(self):
        module = load()
        big = io.BytesIO(b" " * (module.MAX_ANSWER_BYTES + 1))
        with mock.patch.object(module.urllib.request, "urlopen", return_value=big):
            code, _, err = call(module)
        self.assertEqual(code, 1)
        self.assertIn("larger than", err)

    def test_every_gh_call_has_a_time_limit_and_running_out_is_an_error(self):
        module = load()
        run = Run(self, versions("0.5.0", "0.4.0"))
        args = ["--open-issue", "--crate-json", str(run.dir / "crate.json"),
                "--cargo-toml", str(run.dir / "Cargo.toml")]
        done = subprocess.CompletedProcess([], 0, stdout="", stderr="")
        with mock.patch.object(module.subprocess, "run", return_value=done) as gh:
            code, _, err = call(module, *args)
        self.assertEqual(code, 0, err)
        self.assertEqual([c.kwargs.get("timeout") for c in gh.call_args_list], [60, 60])
        expired = subprocess.TimeoutExpired("gh", 60)
        for answers in [[expired], [done, expired]]:
            with mock.patch.object(module.subprocess, "run", side_effect=answers):
                code, _, err = call(module, *args)
            self.assertEqual(code, 1)
            self.assertIn("`gh` failed", err)
            self.assertIn("timed out", err)


if __name__ == "__main__":
    unittest.main()

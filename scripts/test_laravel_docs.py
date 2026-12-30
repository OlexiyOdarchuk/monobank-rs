"""Run the documentation sync in a small workspace without Cargo or the network."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class LaravelDocs(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        package = self.root / "crates/monobank-laravel"
        package.mkdir(parents=True)
        (package / "Cargo.toml").write_text('[package]\nversion = "0.10.3"\n')
        self.lock = self.root / "Cargo.lock"
        self.lock.write_text('[[package]]\nname = "laravel-rust"\nversion = "0.10.2"\n')
        self.doc = package / "README.en.md"
        self.doc.write_text('monobank-laravel = { version = "0.9", features = ["personal"] }\n'
                            'tower = "0.9"\nSince `laravel-rust` 0.3.0. Checked with `laravel-rust` 0.9.1.\n')

    def sync(self, *args):
        script = Path(__file__).resolve().with_name("laravel-docs.py")
        return subprocess.run([sys.executable, script, *args], cwd=self.root, capture_output=True)

    def test_check_is_read_only_and_write_is_idempotent(self):
        original = self.doc.read_bytes()
        self.assertEqual(self.sync("--check").returncode, 1)
        self.assertEqual(self.doc.read_bytes(), original)
        for args in [(), (), ("--check",)]:
            result = self.sync(*args)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.doc.read_text(),
                             'monobank-laravel = { version = "0.10", features = ["personal"] }\n'
                             'tower = "0.9"\nSince `laravel-rust` 0.3.0. Checked with `laravel-rust` 0.10.2.\n')

    def test_wrong_framework_minor_stops_before_writing(self):
        self.lock.write_text('[[package]]\nname = "laravel-rust"\nversion = "0.9.2"\n')
        original = self.doc.read_bytes()
        self.assertEqual(self.sync().returncode, 1)
        self.assertEqual(self.doc.read_bytes(), original)

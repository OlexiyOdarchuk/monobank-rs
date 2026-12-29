"""Check the facade's resolved runtime dependencies, excluding example and test clients."""

from pathlib import Path
import subprocess
import unittest


ROOT = Path(__file__).resolve().parents[1]


def dependencies(*flags):
    tree = subprocess.check_output(
        [
            "cargo", "tree", "--locked", "-p", "monobank", "--edges", "normal",
            "--prefix", "none", "--format", "{p}", *flags,
        ],
        cwd=ROOT,
        text=True,
    )
    return {line.split()[0] for line in tree.splitlines() if line.strip()}


class FacadeGraph(unittest.TestCase):
    def test_default_async_client(self):
        packages = dependencies()
        self.assertTrue({"monobank-personal", "tokio", "reqwest"} <= packages)
        self.assertNotIn("ureq", packages)

    def test_personal_blocking_client(self):
        packages = dependencies("--no-default-features", "--features", "personal,blocking,rustls")
        self.assertTrue({"monobank-personal", "ureq", "rustls"} <= packages)
        self.assertFalse(packages & {"tokio", "reqwest"})

    def test_calls_without_a_client(self):
        packages = dependencies("--no-default-features", "--features", "personal")
        self.assertIn("monobank-personal", packages)
        self.assertFalse(packages & {"tokio", "reqwest", "ureq"})


if __name__ == "__main__":
    unittest.main()

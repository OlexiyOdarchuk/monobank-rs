"""Check which HTTP clients the facade's features pull in.

Reads `cargo tree` without development dependencies, so the clients of the examples and
tests do not count.
"""

from pathlib import Path
import subprocess
import unittest


ROOT = Path(__file__).resolve().parents[1]
APIS = "personal,corporate,acquiring,installment,business,openbanking"
ASYNC = {"tokio", "reqwest", "hyper"}
BLOCKING = {"ureq"}


def dependencies(*flags):
    tree = subprocess.check_output(
        [
            "cargo", "tree", "--locked", "-p", "monobank", "--edges", "normal,build",
            "--prefix", "none", "--format", "{p}", *flags,
        ],
        cwd=ROOT,
        text=True,
    )
    return {line.split()[0] for line in tree.splitlines() if line.strip()}


def without_defaults(features):
    return dependencies("--no-default-features", "--features", features)


class FacadeGraph(unittest.TestCase):
    def test_default_is_the_async_client(self):
        packages = dependencies()
        self.assertLessEqual({"monobank-personal", "tokio", "reqwest", "rustls"}, packages)
        self.assertFalse(packages & BLOCKING)

    def test_blocking_pulls_no_async_client(self):
        for tls in ("rustls", "native-tls"):
            for features in (f"personal,blocking,{tls}", f"{APIS},blocking,{tls}"):
                with self.subTest(features=features):
                    packages = without_defaults(features)
                    self.assertIn("ureq", packages)
                    self.assertFalse(packages & ASYNC)
                    if tls == "native-tls":
                        self.assertFalse(packages & {"rustls", "aws-lc-sys"})

    def test_no_client_unless_asked(self):
        # API, TLS and key features choose no HTTP client by themselves.
        for features in (APIS, f"{APIS},std,rustls", f"{APIS},native-tls,k256-0_14"):
            with self.subTest(features=features):
                packages = without_defaults(features)
                self.assertIn("monobank-personal", packages)
                self.assertFalse(packages & (ASYNC | BLOCKING))


if __name__ == "__main__":
    unittest.main()

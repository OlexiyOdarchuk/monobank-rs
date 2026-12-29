import unittest

from semver import baseline


class Releases(unittest.TestCase):
    def test_newest_stable_release_in_this_repository(self):
        versions = [
            {"num": v, "yanked": v == "1.11.0", "repository": repo}
            for v, repo in [("1.10.0", "sdk"), ("1.9.9", "sdk"), ("1.11.0", "sdk"),
                            ("2.0.0-alpha.1", "sdk"), ("3.0.0", "other")]
        ]
        self.assertEqual(baseline(versions, "sdk"), "1.10.0")

    def test_unpublished(self):
        self.assertIsNone(baseline([], "sdk"))
        self.assertIsNone(baseline([{"num": "1.0.0", "repository": "other", "yanked": False}], "sdk"))


if __name__ == "__main__":
    unittest.main()

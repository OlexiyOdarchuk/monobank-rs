import unittest

from semver import baseline, command, published_elsewhere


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

    def test_releases_of_another_repository_only(self):
        ours = {"num": "1.0.0", "repository": "sdk", "yanked": True}
        other = {"num": "1.0.0", "repository": "old-name", "yanked": False}
        self.assertTrue(published_elsewhere([other], "sdk"))
        self.assertFalse(published_elsewhere([], "sdk"))
        self.assertFalse(published_elsewhere([other, ours], "sdk"))


class Command(unittest.TestCase):
    def test_unreleased_version_bump_is_read_from_the_manifest(self):
        self.assertNotIn("--release-type", command("core", "1.0.0", "1.0.1"))

    def test_published_version_is_checked_as_a_minor_release(self):
        self.assertEqual(command("core", "1.0.0", "1.0.0")[-2:], ["--release-type", "minor"])


if __name__ == "__main__":
    unittest.main()

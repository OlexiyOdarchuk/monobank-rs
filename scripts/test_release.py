"""Regression tests for the checks used to prepare a release."""

import unittest

from endpoints import aliases, missing, paths
from changelog import combine


class Coverage(unittest.TestCase):
    def test_query_parameters_are_not_part_of_a_path(self):
        spec = {"paths": {"/invoice?invoiceId={invoiceId}": {}, "/item/{id}": {}}}
        self.assertEqual(paths(spec), {"/invoice", "/item/{id}"})

    def test_empty_or_malformed_specs_fail(self):
        for spec in [{}, {"paths": {}}, {"paths": ["a"]}, {"paths": {"a": {}}}]:
            with self.assertRaises(ValueError):
                paths(spec)

    def test_ignore_examples_and_non_path_aliases(self):
        code = '''/// #[doc(alias = "/missing")]
            #[doc(alias = "short")]
            #[doc(alias = "/item/{id}")]
            #[doc(alias = "/item")]'''
        self.assertEqual(aliases(code), {"/item", "/item/{id}"})

    def test_block_comments_do_not_count_as_implementations(self):
        code = r'''/// A wildcard URL https://example.org/*
        let pattern = "quoted \"/*";
        let raw = r#"a " /* literal"#;
        #[doc(alias = "/before")]
        /* outer /* nested */
        #[doc(alias = "/unimplemented")]
        */
        #[doc(alias = "/after")]
        let example = r#"
        #[doc(alias = "/example")]
        "#;'''
        self.assertEqual(aliases(code), {"/before", "/after"})

    def test_shared_public_calls_must_still_exist_in_personal(self):
        spec = {"corporate": {"/bank/sync", "/new"}, "personal": {"/bank/sync"}}
        self.assertEqual(missing(spec, {"personal": {"/bank/sync"}, "corporate": set()}),
                         ["corporate /new"])
        self.assertIn("personal /bank/sync", missing(spec, {"personal": set(), "corporate": set()}))


class Changelog(unittest.TestCase):
    def test_keep_history_and_unreleased_heading(self):
        self.assertEqual(
            combine("# Log\n\n## [Unreleased]\n\n## [0.9.0]\n", "1.0.0", ["one\n", "two"]),
            "# Log\n\n## [Unreleased]\n\n## [1.0.0]\n\none\n\ntwo\n\n## [0.9.0]\n")

    def test_refuse_invalid_or_duplicate_releases_and_empty_fragments(self):
        for version, fragments in [("v1", ["a"]), ("1.0.0", ["a"]), ("1.1.0", []),
                                   ("1.1.0", ["a", "  "]), ("01.1.0", ["x"])]:
            with self.assertRaises(ValueError):
                combine("## [Unreleased]\n\n## [1.0.0]\n", version, fragments)

    def test_missing_unreleased_heading(self):
        with self.assertRaises(ValueError):
            combine("# Log\n", "1.0.0", ["one"])


if __name__ == "__main__":
    unittest.main()

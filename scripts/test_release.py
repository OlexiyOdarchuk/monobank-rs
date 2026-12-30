"""Regression tests for the checks used to prepare a release."""

from datetime import date
import hashlib
import unittest

from endpoints import aliases, dead_doc_links, missing, paths, portal_routes, unchanged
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


    def test_listed_exclusions_are_not_gaps_and_only_for_their_api(self):
        spec = {"acquiring": {"/old", "/new"}, "installment": {"/old"}}
        actual = {"acquiring": set(), "installment": set()}
        excluded = {"acquiring /old": "the bank has switched it off"}
        self.assertEqual(missing(spec, actual, excluded),
                         ["acquiring /new", "installment /old"])


class Pins(unittest.TestCase):
    # sha256 of b'{"a": 1, "b": "\xd1\x97"}' (sorted keys, non-ASCII kept) and of b"a: 1\n".
    JSON_PIN = hashlib.sha256('{"a": 1, "b": "ї"}'.encode()).hexdigest()

    def test_json_is_compared_in_canonical_form(self):
        self.assertTrue(unchanged("personal.json", '{\n "b": "ї",\n "a": 1\n}'.encode(), self.JSON_PIN))
        self.assertFalse(unchanged("personal.json", b'{"a": 2}', self.JSON_PIN))

    def test_yaml_is_compared_as_served(self):
        pin = hashlib.sha256(b"a: 1\n").hexdigest()
        self.assertTrue(unchanged("corp-api.yaml", b"a: 1\n", pin))
        self.assertFalse(unchanged("corp-api.yaml", b"a:  1\n", pin))

    def test_portal_routes_come_from_the_pinned_page_names(self):
        pins = {"personal": {}, "acquiring-portal/dev/errors": {},
                "acquiring-portal/methods/qr/post--api--merchant--invoice--create": {},
                "acquiring-portal/methods/ia/post--api--merchant--invoice--create": {}}
        self.assertEqual(portal_routes(pins), {"/api/merchant/invoice/create"})

    def test_no_pinned_portal_routes_is_an_error(self):
        with self.assertRaises(ValueError):
            portal_routes({"personal": {}})


class DocLinks(unittest.TestCase):
    """Every link to a page of the portal's acquiring or chast section names a pinned page."""

    PINS = {"installment": {}, "chast-portal/index": {},
            "chast-portal/servisy/zaiavky-na-pch/post--api--order--create": {},
            "acquiring-portal/index": {}, "acquiring-portal/methods/ia": {}}

    def test_pinned_pages_and_section_roots_pass(self):
        text = """/// [docs](https://monobank.ua/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--create)
            /// <https://monobank.ua/api-docs/chast>, https://monobank.ua/api-docs/chast/.
            /// https://monobank.ua/api-docs/acquiring/methods/ia#section and
            /// `https://monobank.ua/api-docs/acquiring`; https://monobank.ua/api-docs/monobank"""
        self.assertEqual(dead_doc_links(self.PINS, {"a.rs": text}), [])

    def test_a_page_that_is_not_pinned_is_dead(self):
        text = """/// https://monobank.ua/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--gone
            /// [x](https://monobank.ua/api-docs/acquiring/methods/ia/old)"""
        self.assertEqual(dead_doc_links(self.PINS, {"src/a.rs": text}), [
            "src/a.rs: https://monobank.ua/api-docs/acquiring/methods/ia/old",
            "src/a.rs: https://monobank.ua/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--gone",
        ])

    def test_the_section_name_ends_at_a_slash_or_the_link(self):
        # Without the roots pinned, reading these as the roots would report them.
        pins = {name: pin for name, pin in self.PINS.items() if not name.endswith("/index")}
        text = """/// https://monobank.ua/api-docs/acquiring-old/x
            /// https://monobank.ua/api-docs/chastx/y and https://monobank.ua/api-docs/chast2"""
        self.assertEqual(dead_doc_links(pins, {"a.rs": text}), [])

    def test_http_and_www_are_checked_too(self):
        text = """/// http://monobank.ua/api-docs/chast/gone
            /// https://www.monobank.ua/api-docs/acquiring/methods/ia/old"""
        self.assertEqual(dead_doc_links(self.PINS, {"a.rs": text}), [
            "a.rs: http://monobank.ua/api-docs/chast/gone",
            "a.rs: https://www.monobank.ua/api-docs/acquiring/methods/ia/old",
        ])

    def test_an_encoded_or_non_ascii_tail_is_part_of_the_link(self):
        text = """/// https://monobank.ua/api-docs/acquiring/methods/ia%2Fold
            /// https://monobank.ua/api-docs/chast/servisy/заявки)"""
        self.assertEqual(dead_doc_links(self.PINS, {"a.rs": text}), [
            "a.rs: https://monobank.ua/api-docs/acquiring/methods/ia%2Fold",
            "a.rs: https://monobank.ua/api-docs/chast/servisy/заявки",
        ])

    def test_index_is_not_a_page_of_the_portal(self):
        text = "/// https://monobank.ua/api-docs/chast/index"
        self.assertEqual(dead_doc_links(self.PINS, {"a.rs": text}),
                         ["a.rs: https://monobank.ua/api-docs/chast/index"])

    def test_no_pins_of_a_section_is_an_error(self):
        with self.assertRaises(ValueError):
            dead_doc_links({"acquiring-portal/index": {}}, {"a.rs": "https://monobank.ua/api-docs/chast"})


class Changelog(unittest.TestCase):
    def test_keep_history_and_unreleased_heading(self):
        self.assertEqual(
            combine("# Log\n\n## [Unreleased]\n\n## [0.9.0]\n", "1.0.0", ["one\n", "two"], date(2026, 1, 5)),
            "# Log\n\n## [Unreleased]\n\n## [1.0.0] - 2026-01-05\n\none\n\ntwo\n\n## [0.9.0]\n")

    def test_refuse_invalid_or_duplicate_releases_and_empty_fragments(self):
        for version, fragments in [("v1", ["a"]), ("1.0.0", ["a"]), ("1.1.0", []),
                                   ("1.1.0", ["a", "  "]), ("01.1.0", ["x"])]:
            with self.assertRaises(ValueError):
                combine("## [Unreleased]\n\n## [1.0.0] - 2025-12-01\n", version, fragments,
                        date(2026, 1, 5))

    def test_missing_unreleased_heading(self):
        with self.assertRaises(ValueError):
            combine("# Log\n", "1.0.0", ["one"], date(2026, 1, 5))



class ReleaseTags(unittest.TestCase):
    def args(self, tag, packages=""):
        from release import publish_args
        return publish_args(tag, packages, "1.2.3", "0.7.1")

    def test_laravel_only(self):
        for packages in ("", "monobank-laravel"):
            self.assertEqual(self.args("monobank-laravel-v0.7.1", packages),
                             ["--package", "monobank-laravel"])

    def test_sdk_excludes_laravel_even_on_resume(self):
        self.assertEqual(self.args("v1.2.3"), ["--workspace", "--exclude", "monobank-laravel"])
        self.assertEqual(self.args("v1.2.3", "monobank-core monobank"),
                         ["--package", "monobank-core", "--package", "monobank"])

    def test_wrong_version_scope_or_unsafe_package(self):
        for tag, packages in [
            ("v0.7.1", ""), ("monobank-laravel-v1.2.3", ""), ("v1.2.3-extra", ""),
            ("monobank-laravel-v0.7.1", "monobank-laravel monobank"),
            ("v1.2.3", "monobank-laravel"), ("v1.2.3", "monobank\n--allow-dirty"),
        ]:
            with self.subTest(tag=tag, packages=packages), self.assertRaises(ValueError):
                self.args(tag, packages)

    def test_placeholder_version_is_never_released(self):
        from release import publish_args
        for tag in ("v0.0.0", "monobank-laravel-v0.0.0"):
            with self.assertRaises(ValueError):
                publish_args(tag, "", "0.0.0", "0.0.0")


if __name__ == "__main__":
    unittest.main()

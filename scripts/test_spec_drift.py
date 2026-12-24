"""Tests of spec-drift.py, run in CI: `python3 -m unittest scripts/test_spec_drift.py`.

Nothing goes to the network: the downloads are replaced with texts written here. The
expected values are written by hand from the JavaScript rules (ECMAScript literals),
never taken from the parser's own output.
"""
import hashlib
import importlib.util
import pathlib
import tempfile
import time
import unittest
from unittest import mock

SCRIPT = pathlib.Path(__file__).resolve().parent / "spec-drift.py"
_spec = importlib.util.spec_from_file_location("spec_drift", SCRIPT)
drift = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(drift)


def lit(text):
    value, end = drift.js_literal(text)
    return value, end


class LiteralTest(unittest.TestCase):
    def test_object_array_and_keys(self):
        value, end = lit("""{a:1,"b":'x',$c_1:[1,2,],'d e':{f:null},7:true,}rest""")
        self.assertEqual(value, {"a": 1, "b": "x", "$c_1": [1, 2], "d e": {"f": None}, "7": True})
        self.assertEqual(end, len("""{a:1,"b":'x',$c_1:[1,2,],'d e':{f:null},7:true,}"""))

    def test_whitespace_between_tokens(self):
        self.assertEqual(lit(" { a : [ 1 , 2 ] ,\n b : { } } ")[0], {"a": [1, 2], "b": {}})

    def test_later_duplicate_key_wins(self):
        # As in JavaScript: the last property of the same name is the one kept.
        self.assertEqual(lit("{a:1,a:2}")[0], {"a": 2})

    def test_minified_booleans(self):
        self.assertEqual(lit("[!0,!1,true,false,null]")[0], [True, False, True, False, None])

    def test_string_escapes(self):
        cases = {
            r'"a\"b\\c"': 'a"b\\c',
            r"'it\'s'": "it's",
            r'"\n\t\r\b\f\v\0"': "\n\t\r\b\f\v\0",
            r'"\x41\u0042\u{43}"': "ABC",
            r'"\u{1F600}"': "\U0001F600",
            r'"\uD83D\uDE00"': "\U0001F600",
            r'"\/\q"': "/q",  # an unneeded escape is the character itself
            '"a\\\nb"': "ab",  # a line continuation
            '"a\\\r\nb"': "ab",
            '"ґ\u2028"': "ґ\u2028",
        }
        for text, want in cases.items():
            with self.subTest(text=text):
                self.assertEqual(lit(text)[0], want)

    def test_template_literals(self):
        self.assertEqual(lit("`a\nb`")[0], "a\nb")
        self.assertEqual(lit("`a\r\nb\rc`")[0], "a\nb\nc")
        self.assertEqual(lit("`cost: $5, {x}`")[0], "cost: $5, {x}")
        self.assertEqual(lit(r"`\`q\``")[0], "`q`")

    def test_numbers(self):
        cases = {"0": 0, "5000": 5000, "-12": -12, ".5": 0.5, "1.25": 1.25, "-1.25": -1.25,
                 "1e-3": 0.001, "2.5E1": 25, "0x1F": 31, "0o17": 15, "0b101": 5}
        for text, want in cases.items():
            with self.subTest(text=text):
                got = lit(text)[0]
                self.assertEqual(got, want)
                self.assertIs(type(got), type(want))

    def test_integral_numbers_are_integers(self):
        # JavaScript has one number type: 5e3, 5000.0 and 5000 are the same value, and
        # the canonical hash has to see one spelling.
        for text in ("5000", "5000.0", "5e3", "5E+3", "5000.", "50e2"):
            with self.subTest(text=text):
                got = lit(text)[0]
                self.assertEqual(got, 5000)
                self.assertIs(type(got), int)

    def test_refuses_what_is_not_a_literal(self):
        for text in (
            "foo", "{a:b}", "{a}", "{...a}", "[...a]", "f()", "void 0", "undefined",
            "{a:1+2}", "{a:`x${y}`}", "`${y}`", "{[k]:1}", "{a:/re/}", "{a:/*c*/1}",
            "010", "10n", "1_000", "Infinity", "NaN", "1e999", "{a:1", "[1,2", "{a 1}",
            "{a:1 b:2}", '"open', "'a\nb'", r'"\uD800"', r'"\uDC00"', r'"\u{110000}"',
            r'"\x4"', r'"\u12"', r'"\08"', r'"\1"', "",
            # Digits other than ASCII 0-9 are not JavaScript numbers.
            "{\u00b2:1}", "{\u0661:1}", "\u0661", "-\u0661", "[\u00b2]", '"\\x\u0661\u0661"',
        ):
            with self.subTest(text=text):
                with self.assertRaises(ValueError):
                    drift.js_literal(text)

    def test_octal_escape_digit_check_is_ascii(self):
        # "\0" followed by a non-ASCII digit is NUL and that digit, not an octal escape.
        self.assertEqual(lit('"\\0\u0661"')[0], "\0\u0661")

    def test_deep_nesting_is_refused(self):
        with self.assertRaises(ValueError):
            drift.js_literal("[" * 1000 + "]" * 1000)


SPEC_A = '{openapi:"3.0.3",info:{title:"Acquiring",version:"v2412"},paths:{"/api/merchant/invoice/create":{post:{x:5e3}}}}'
SPEC_M = '{openapi:"3.0.3",info:{title:"Monobank open API",version:"v2303"},paths:{"/bank/currency":{get:{}}}}'
TITLE, PATH = "Acquiring", "/api/merchant/invoice/create"


class BundleSpecTest(unittest.TestCase):
    def test_picks_by_title_and_path(self):
        text = f"var n={SPEC_M},t={SPEC_A},s=n.info;const f=()=>{{return 1}};"
        spec = drift.bundle_spec([text], TITLE, PATH)
        self.assertEqual(spec["info"]["version"], "v2412")
        self.assertEqual(spec["paths"][PATH]["post"]["x"], 5000)

    def test_each_source_finds_its_own_spec_in_one_file(self):
        # The portal ships the acquiring spec and the monobank section's in one file.
        text = f"var n={SPEC_A},t={SPEC_M};"
        for name, want in (("acquiring-portal", "v2412"), ("monobank-portal", "v2303")):
            with self.subTest(name=name):
                _, title, path = drift.SOURCES[name][1].split(":", 2)
                self.assertEqual(drift.bundle_spec([text], title, path)["info"]["version"], want)

    def test_needs_both_the_title_and_the_path(self):
        other_path = SPEC_A.replace(PATH, "/api/other")
        other_title = SPEC_A.replace('"Acquiring"', '"Checkout"')
        with self.assertRaisesRegex(ValueError, "no object"):
            drift.bundle_spec([f"var a={other_path},b={other_title};"], TITLE, PATH)

    def test_looks_in_every_file(self):
        spec = drift.bundle_spec(["var a={x:1};", f"var b={SPEC_A};"], TITLE, PATH)
        self.assertEqual(spec["info"]["title"], TITLE)

    def test_same_object_twice_is_one(self):
        spec = drift.bundle_spec([f"var a={SPEC_A},b={SPEC_A};"], TITLE, PATH)
        self.assertEqual(spec["info"]["version"], "v2412")

    def test_two_different_objects_are_an_error(self):
        newer = SPEC_A.replace("v2412", "v2501")
        with self.assertRaisesRegex(ValueError, "more than one"):
            drift.bundle_spec([f"var a={SPEC_A},b={newer};"], TITLE, PATH)

    def test_unreadable_copy_that_mentions_the_spec_is_an_error(self):
        # A readable older copy must not stand in for a newer one that cannot be read.
        broken = SPEC_A.replace("5e3", "f(1)")
        for mention in (broken, broken.replace('"Acquiring"', "x")):
            with self.subTest(mention=mention):
                with self.assertRaisesRegex(ValueError, "could not be read"):
                    drift.bundle_spec([f"var a={SPEC_A},b={mention};"], TITLE, PATH)

    def test_unreadable_object_that_does_not_mention_it_is_skipped(self):
        spec = drift.bundle_spec([f"var a={{x:f(1),y:'{{'}},b={SPEC_A};"], TITLE, PATH)
        self.assertEqual(spec["info"]["title"], TITLE)

    def test_many_unreadable_candidates_fail_fast(self):
        # Each unreadable candidate is read again to its closing bracket; text made of
        # nothing else must not take quadratic time (CI's endpoints job has 10 minutes).
        for text in ("x={" * 20000, "x={a:f()," * 20000 + "}" * 20000):
            with self.subTest(text=text[:12]):
                started = time.monotonic()
                with self.assertRaisesRegex(ValueError, "unreadable"):
                    drift.bundle_spec([text], TITLE, PATH)
                self.assertLess(time.monotonic() - started, 5)

    def test_a_few_unreadable_candidates_are_fine(self):
        text = "".join(f"var u{i}={{x:f({i})}};" for i in range(50)) + f"var s={SPEC_A};"
        self.assertEqual(drift.bundle_spec([text], TITLE, PATH)["info"]["title"], TITLE)

    def test_only_assignments_are_candidates(self):
        for text in (f"x=>{SPEC_A}", f"if(a=={SPEC_A})", f"a!=={SPEC_A}", f"f({SPEC_A})"):
            with self.subTest(text=text):
                with self.assertRaisesRegex(ValueError, "no object"):
                    drift.bundle_spec([text], TITLE, PATH)


class SourceEndTest(unittest.TestCase):
    def test_passes_over_strings_and_comments(self):
        cases = {
            "{a:'}',b:\"}\",c:`}`}tail": len("{a:'}',b:\"}\",c:`}`}"),
            "{/* } */a:1}tail": len("{/* } */a:1}"),
            "{a:1 // }\n}tail": len("{a:1 // }\n}"),
            "{a:'\\'}'}tail": len("{a:'\\'}'}"),
            "{a:[(1)]}tail": len("{a:[(1)]}"),
        }
        for text, want in cases.items():
            with self.subTest(text=text):
                self.assertEqual(drift._source_end(text, 0), want)

    def test_a_bracket_that_never_closes_runs_to_the_end(self):
        for text in ("{a:1", "{/* }", "{// }"):
            with self.subTest(text=text):
                self.assertEqual(drift._source_end(text, 0), len(text))


class FollowBundleTest(unittest.TestCase):
    FILES = {
        "https://monobank.ua/assets/index-AbC_1.js": 'import"./main-Xy-9.js";',
        "https://monobank.ua/assets/main-Xy-9.js": 'const p=()=>import("./pages-api_docs-Q1.js")',
        "https://monobank.ua/assets/pages-api_docs-Q1.js": 'import{d}from"./openapi-data-Zz_.js"',
        "https://monobank.ua/assets/openapi-data-Zz_.js": f"var n={SPEC_A};export{{n as d}};",
    }
    PAGE = '<script type="module" src="/assets/index-AbC_1.js"></script>'

    def fake_fetch(self, files):
        def fetch(url, attempts=3):
            if url not in files:
                raise OSError(f"HTTP 404 {url}")
            return files[url].encode()
        return fetch

    def test_follows_every_hop(self):
        with mock.patch.object(drift, "fetch", self.fake_fetch(self.FILES)):
            texts = drift.follow_bundle("https://monobank.ua/api-docs/acquiring", self.PAGE)
        self.assertEqual(texts, [self.FILES["https://monobank.ua/assets/openapi-data-Zz_.js"]])

    def test_a_missing_hop_is_named(self):
        for hop in ("main", "pages-api_docs", "openapi-data"):
            files = {url: text for url, text in self.FILES.items()}
            for url, text in files.items():
                files[url] = text.replace(f"./{hop}-", "./other-")
            with self.subTest(hop=hop), mock.patch.object(drift, "fetch", self.fake_fetch(files)):
                with self.assertRaisesRegex(ValueError, f"no reference to {hop}-"):
                    drift.follow_bundle("https://monobank.ua/api-docs/acquiring", self.PAGE)

    def test_too_many_files_in_one_hop(self):
        page = "".join(f'<script src="/assets/index-{i}.js"></script>' for i in range(drift.MAX_HOP_FILES + 1))
        with mock.patch.object(drift, "fetch", self.fake_fetch(self.FILES)):
            with self.assertRaisesRegex(ValueError, "references to index-"):
                drift.follow_bundle("https://monobank.ua/api-docs/acquiring", page)

    def test_a_similar_name_is_not_a_hop(self):
        page = '<script src="/assets/pages-index-1.js"></script>'
        with mock.patch.object(drift, "fetch", self.fake_fetch(self.FILES)):
            with self.assertRaisesRegex(ValueError, "no reference to index-"):
                drift.follow_bundle("https://monobank.ua/api-docs/acquiring", page)

    def test_digest_of_a_bundle_source(self):
        files = dict(self.FILES)
        files["https://monobank.ua/api-docs/acquiring"] = self.PAGE
        sources = {"acquiring-portal": ("https://monobank.ua/api-docs/acquiring", f"bundle:{TITLE}:{PATH}")}
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(drift, "fetch", self.fake_fetch(files)), \
                mock.patch.object(drift, "SOURCES", sources), \
                mock.patch.object(drift, "SPECS", pathlib.Path(tmp)):
            sha, version = drift.digest("acquiring-portal")
            self.assertTrue((pathlib.Path(tmp) / "acquiring-portal.json").exists())
        # json.dumps(sort_keys=True, ensure_ascii=False) of the object, 5e3 as 5000.
        canonical = ('{"info": {"title": "Acquiring", "version": "v2412"}, "openapi": "3.0.3", '
                     '"paths": {"/api/merchant/invoice/create": {"post": {"x": 5000}}}}')
        self.assertEqual(sha, hashlib.sha256(canonical.encode()).hexdigest())
        self.assertEqual(version, "v2412")


if __name__ == "__main__":
    unittest.main()


class PortalSectionsTest(unittest.TestCase):
    """The portal sections pinned page by page: acquiring and Покупка частинами (chast)."""

    def test_both_sections_are_pinned(self):
        self.assertEqual(drift.PORTAL_SECTIONS, {
            "acquiring-portal": "/api-docs/acquiring",
            "chast-portal": "/api-docs/chast",
        })

    def test_links_stay_in_their_section(self):
        page = """
            <a href="/api-docs/chast">root</a>
            <a href="/api-docs/chast/servisy/zaiavky-na-pch/">section, trailing slash</a>
            <a href="/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--create#body">method</a>
            <a href="/api-docs/chast/servisy/qr-koshyk?x=1">with a query</a>
            <a href="/api-docs/chast/dev/ai-tools/skill">for AI tools</a>
            <a href="/api-docs/acquiring/methods/ia">another section</a>
            <a href="/api-docs/chastx">a similar name</a>
            <a href="https://monobank.ua/api-docs/chast/servisy/zvitnist">absolute</a>
            <a href="/api-docs/chast/Servisy">capitals</a>
        """
        self.assertEqual(drift.portal_links(page, "/api-docs/chast"), {
            "/api-docs/chast",
            "/api-docs/chast/servisy/zaiavky-na-pch",
            "/api-docs/chast/servisy/zaiavky-na-pch/post--api--order--create",
            "/api-docs/chast/servisy/qr-koshyk",
        })
        self.assertEqual(drift.portal_links(page, "/api-docs/acquiring"),
                         {"/api-docs/acquiring/methods/ia"})

    def test_discovery_follows_the_links_of_one_section(self):
        def page(body):
            return f"<html><main>{body}</main></html>".encode()
        site = {
            "https://monobank.ua/api-docs/chast": page(
                'Покупка частинами <a href="/api-docs/chast/servisy/zvitnist">s</a>'
                '<a href="/api-docs/acquiring">other</a>'),
            "https://monobank.ua/api-docs/chast/servisy/zvitnist": page(
                'Звітність <a href="/api-docs/chast/servisy/zvitnist/post--api--store--report">m</a>'),
            "https://monobank.ua/api-docs/chast/servisy/zvitnist/post--api--store--report": page(
                "POST /api/store/report"),
        }
        with mock.patch.object(drift, "fetch", side_effect=lambda url: site[url]):
            texts, errors = drift.portal_discover("/api-docs/chast")
        self.assertEqual(errors, {})
        self.assertEqual(sorted(texts), [
            "index", "servisy/zvitnist", "servisy/zvitnist/post--api--store--report"])
        self.assertIn("POST /api/store/report", texts["servisy/zvitnist/post--api--store--report"])

    def test_each_section_has_its_own_pins_and_folder(self):
        def page(body):
            return f"<html><main>{body}</main></html>".encode()
        site = {
            "https://monobank.ua/api-docs/acquiring": page("Еквайринг, сторінка"),
            "https://monobank.ua/api-docs/chast": page("Покупка частинами, сторінка"),
        }
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(drift, "SPECS", pathlib.Path(tmp)), \
                mock.patch.object(drift, "fetch", side_effect=lambda url: site[url]):
            current, drifted, failed = {}, [], []

            def compare(name, sha, version):
                current[name] = {"sha256": sha}
                return "new"
            for group, root in drift.PORTAL_SECTIONS.items():
                drift.check_portal({}, compare, current, drifted, failed, False, group, root)
            self.assertEqual(failed, [])
            self.assertEqual(sorted(current), ["acquiring-portal/index", "chast-portal/index"])
            self.assertEqual(
                (pathlib.Path(tmp) / "chast-portal" / "index.txt").read_text(encoding="utf-8"),
                "Покупка частинами, сторінка\n")
            self.assertEqual(
                current["chast-portal/index"]["sha256"],
                hashlib.sha256("Покупка частинами, сторінка\n".encode()).hexdigest())

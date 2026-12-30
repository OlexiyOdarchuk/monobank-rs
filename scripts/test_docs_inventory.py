import importlib.util
from pathlib import Path
import re
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location(
    "docs_inventory", Path(__file__).with_name("docs-inventory.py")
)
inventory = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(inventory)


def crate(files):
    root = Path(tempfile.mkdtemp())
    for name, text in files.items():
        path = root / "src" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
    return root


def call(client, name, forms, *requests):
    return {"client": client, "name": name, "forms": forms.split(), "requests": list(requests)}


# A crate that declares its calls in the list: the pure, async and blocking forms of each
# come from one definition.
LISTED = """\
monobank_core::endpoints! {
    /// The pure forms.
    pub(crate) mod jar_calls;
    #[cfg(feature = "tokio")]
    impl JarClient via send;
    impl blocking::JarClient via send;

    /// A jar. `GET /bank/jar/{id}`.
    #[guard(check())]
    #[doc(alias = "/bank/jar/{id}")]
    #[doc(alias = "getJar")]
    #[cfg_attr(
        docsrs,
        doc(cfg(feature = "std"))
    )]
    pub fn jar(&self, id: &str) -> Jar {
        ApiRequest::get("/bank/jar/{id}").param("id", id)
    }

    /// Sets it. `POST /personal/webhook`; the bank then calls `GET` on your address.
    #[doc(alias = "/personal/webhook")]
    pub fn set_webhook(
        &self,
        url: &str,
    ) -> () {
        webhook(url)
    }

    /// Not for users of the crate. `GET /internal`.
    #[doc(alias = "/internal")]
    pub(crate) fn internal(&self) -> () {
        ApiRequest::get("/internal")
    }
}
"""


class Calls(unittest.TestCase):
    def test_a_call_in_the_list_is_under_its_client_with_all_three_forms(self):
        root = crate({"lib.rs": "mod jar;\n", "jar.rs": LISTED})
        self.assertEqual(
            inventory.calls(root),
            [
                call("JarClient", "jar", "pure async blocking", "GET /bank/jar/{id}"),
                call("JarClient", "set_webhook", "pure async blocking", "POST /personal/webhook"),
            ],
        )

    def test_a_list_without_a_blocking_line_has_no_blocking_form(self):
        root = crate({"lib.rs": (
            "endpoints! {\n"
            "    pub mod calls;\n"
            "    impl Client via send;\n"
            "\n"
            "    /// `GET /a`.\n"
            '    #[doc(alias = "/a")]\n'
            "    pub fn a(&self) -> u8 {\n"
            '        ApiRequest::get("/a")\n'
            "    }\n"
            "}\n"
        )})
        self.assertEqual(inventory.calls(root), [call("Client", "a", "pure async", "GET /a")])

    def test_forms_written_by_hand_join_into_one_call(self):
        root = crate({
            "calls.rs": (
                "/// `GET /s/{from}/{to}`, or `GET /s/{from}` without an end.\n"
                '#[doc(alias = "/s/{from}/{to}")]\n'
                "pub fn statement(from: u8) {}\n"
            ),
            "client.rs": (
                "mod with_tokio {\n"
                "    impl Client {\n"
                "        /// `GET /s/{from}/{to}`.\n"
                '        #[doc(alias = "/s/{from}/{to}")]\n'
                "        pub async fn statement(&self) {}\n"
                "    }\n"
                "}\n"
            ),
            "blocking.rs": (
                "impl Client {\n"
                '    #[doc(alias = "/s/{from}/{to}")]\n'
                "    pub fn statement(&self) {}\n"
                "}\n"
            ),
        })
        self.assertEqual(
            inventory.calls(root),
            [call("Client", "statement", "pure async blocking", "GET /s/{from}/{to}")],
        )

    def test_the_blocking_client_named_by_its_path_is_the_same_client(self):
        root = crate({"guarantee.rs": (
            "pub(crate) mod pdf_calls {\n"
            "    /// `POST /letter`.\n"
            '    #[doc(alias = "/letter")]\n'
            "    pub fn letter() {}\n"
            "}\n"
            "impl Client {\n"
            "    /// `POST /letter`.\n"
            '    #[doc(alias = "/letter")]\n'
            "    pub async fn letter(&self) {}\n"
            "}\n"
            "impl crate::blocking::Client {\n"
            '    #[doc(alias = "/letter")]\n'
            "    pub fn letter(&self) {}\n"
            "}\n"
        )})
        self.assertEqual(
            inventory.calls(root),
            [call("Client", "letter", "pure async blocking", "POST /letter")],
        )

    def test_a_pure_function_no_client_has_is_listed_under_calls(self):
        root = crate({"calls.rs": (
            "/// `GET /k`.\n"
            '#[doc(alias = "/k")]\n'
            "pub fn key() {}\n"
        )})
        self.assertEqual(inventory.calls(root), [call("calls", "key", "pure", "GET /k")])

    def test_a_method_with_two_aliases_is_one_call_with_two_paths(self):
        root = crate({"lib.rs": (
            "impl Client {\n"
            "    /// Reads a jar. `GET /bank/jar/{id}`.\n"
            '    #[doc(alias = "/bank/jar")]\n'
            '    #[doc(alias = "/bank/jar/{id}")]\n'
            '    #[doc(alias = "jar")]\n'
            "    pub async fn by_long_id(&self) {}\n"
            "}\n"
        )})
        # A path no doc line names with a method is listed bare.
        self.assertEqual(
            inventory.calls(root),
            [call("Client", "by_long_id", "async", "/bank/jar", "GET /bank/jar/{id}")],
        )

    def test_an_alias_without_a_method_after_it_is_dropped(self):
        root = crate({"lib.rs": (
            '#[doc(alias = "/orphan")]\n'
            "struct NotAFunction;\n"
            "impl Client {\n"
            "    pub fn plain(&self) {}\n"
            '    #[doc(alias = "/private")]\n'
            "    fn private(&self) {}\n"
            "    pub fn after(&self) {}\n"
            "}\n"
        )})
        self.assertEqual(inventory.calls(root), [])

    def test_the_client_is_the_type_of_the_impl_block(self):
        root = crate({"lib.rs": (
            "impl<T: Send> Wrapper for JarClient {\n"
            "    /// `POST https://send.monobank.ua/api/handler` with a body.\n"
            '    #[doc(alias = "/api/handler")]\n'
            "    pub async fn by_short_id(&self) {}\n"
            "}\n"
        )})
        self.assertEqual(
            inventory.calls(root),
            [call("JarClient", "by_short_id", "async", "POST /api/handler")],
        )


class Modules(unittest.TestCase):
    def test_nested_public_modules_count_and_private_or_hidden_ones_do_not(self):
        root = crate({
            "lib.rs": "pub mod webhook;\nmod inner;\npub mod __private;\n",
            "webhook/mod.rs": "pub mod relay;\n",
            "webhook/relay/mod.rs": "",
            "inner.rs": "pub mod unreachable;\n",
        })
        self.assertEqual(inventory.modules(root), ["webhook", "webhook::relay"])


class Regions(unittest.TestCase):
    def test_an_outer_region_holds_the_lines_of_an_inner_one(self):
        code = (
            "// region: outer\n"
            "let a = 1;\n"
            "// region: inner\n"
            "let b = 2;\n"
            "// endregion\n"
            "// endregion\n"
        )
        found = inventory.regions(code)
        self.assertEqual(found["inner"], "let b = 2;")
        self.assertEqual(found["outer"], "let a = 1;\nlet b = 2;")


class Names(unittest.TestCase):
    def test_a_name_counts_only_as_code(self):
        pattern = inventory.names("statement")
        for text in ("client.statement(", "personal::statement", "`statement`", "statement(x)"):
            self.assertTrue(pattern.search(text), text)
        for text in ("Read the statement for May", "statement_stream(", "`statements`"):
            self.assertFalse(pattern.search(text), text)


class About(unittest.TestCase):
    def test_a_text_is_about_an_api_by_its_folder_or_its_paths(self):
        self.assertTrue(inventory.about("business", "guides/business/statement", ""))
        self.assertTrue(inventory.about("business", "x", "use monobank::business::Client;"))
        self.assertTrue(inventory.about("business", "x", "monobank_business::Client"))
        self.assertFalse(inventory.about("business", "guides/personal/statements", "personal::"))


SKIPPED = re.compile(
    r'//[^\n]*'
    r'|r(#*)"(?s:.*?)"\1'
    r"|'(?:\\.|[^'\\\n])'"
    r'|"(?:\\(?s:.)|[^"\\])*"'
)
LIST = re.compile(r"^(?:monobank_core::)?endpoints! \{", re.MULTILINE)


def listed_calls(crate):
    """(client, name) of every `pub fn` in the crate's `endpoints!` blocks.

    Found by matching braces, apart from the reader under test, so that a call it
    loses is noticed.
    """
    found = []
    for file in sorted((crate / "src").rglob("*.rs")):
        # Comments, strings and character literals may hold braces and quotes.
        text = file.read_text(encoding="utf-8")
        code = SKIPPED.sub("", text)
        blocks = list(LIST.finditer(code))
        # None may be lost with a string that was not skipped as one.
        assert len(blocks) == len(LIST.findall(text)), f"{file}: a list was skipped"
        for block in blocks:
            depth, end = 1, block.end()
            while depth:
                depth += {"{": 1, "}": -1}.get(code[end], 0)
                end += 1
            # rustfmt closes the macro at column 0; anything else is a lost count.
            assert code[end - 2 : end] == "\n}", f"{file}: unmatched braces"
            body = code[block.end() : end]
            client = re.search(r"\bimpl ([\w:]+) via\b", body).group(1).rsplit("::", 1)[-1]
            found += [(client, name) for name in re.findall(r"\bpub fn (\w+)", body)]
    return found


class RealCrates(unittest.TestCase):
    def test_every_call_of_every_list_is_in_the_inventory_under_its_client(self):
        for api in ("personal", "corporate", "business", "acquiring", "installment", "openbanking"):
            with self.subTest(api):
                path = inventory.CRATES / f"monobank-{api}"
                listed = listed_calls(path)
                self.assertTrue(listed, "no `endpoints!` list found")
                inventoried = {(row["client"], row["name"]) for row in inventory.calls(path)}
                self.assertEqual(sorted(set(listed) - inventoried), [])


if __name__ == "__main__":
    unittest.main()

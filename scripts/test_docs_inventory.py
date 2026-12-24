import importlib.util
from pathlib import Path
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


class Calls(unittest.TestCase):
    def test_a_method_with_two_aliases_is_one_call_with_two_paths(self):
        root = crate({"lib.rs": (
            "impl Client {\n"
            "    /// Reads a jar.\n"
            '    #[doc(alias = "/bank/jar")]\n'
            '    #[doc(alias = "/bank/jar/{id}")]\n'
            '    #[doc(alias = "jar")]\n'
            "    pub async fn by_long_id(&self) {}\n"
            "}\n"
        )})
        self.assertEqual(
            inventory.calls(root),
            [("Client", "by_long_id", "/bank/jar"), ("Client", "by_long_id", "/bank/jar/{id}")],
        )

    def test_an_alias_without_a_method_after_it_is_dropped(self):
        root = crate({"lib.rs": (
            '#[doc(alias = "/orphan")]\n'
            "struct NotAFunction;\n"
            "impl Client {\n"
            "    pub fn plain(&self) {}\n"
            "}\n"
        )})
        self.assertEqual(inventory.calls(root), [])

    def test_the_owner_is_the_type_of_the_impl_block(self):
        root = crate({"lib.rs": (
            "impl<T: Send> Wrapper for JarClient {\n"
            '    #[doc(alias = "/api/handler")]\n'
            "    pub async fn by_short_id(&self) {}\n"
            "}\n"
        )})
        self.assertEqual(inventory.calls(root), [("JarClient", "by_short_id", "/api/handler")])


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


if __name__ == "__main__":
    unittest.main()

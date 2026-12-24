//! The hand-written Laravel routes that the API crates' docs show are the `routes` regions
//! of this crate's `examples/*_by_hand.rs`, which CI compiles. This test keeps the two the
//! same text, so the docs never show code that does not build (#227).

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

use std::fs;
use std::path::Path;

/// The lines of the `// region: routes` block of an example.
fn region(example: &str) -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("examples/{example}.rs"));
    let text = fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|l| *l == "// region: routes")
        .unwrap();
    let end = lines.iter().position(|l| *l == "// endregion").unwrap();
    lines[start + 1..end]
        .iter()
        .map(|l| (*l).to_owned())
        .collect()
}

/// The lines of the `ignore` block in a crate's module docs that starts with the route
/// file's comment, without the `//! ` prefix.
fn shown(doc: &str) -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(doc);
    let text = fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let first =
        "//! // src/routes/webhooks.rs, registered with `routing.routes(routes::webhooks::routes)`";
    let start = lines.iter().position(|l| *l == first).unwrap();
    assert_eq!(lines[start - 1], "//! ```ignore", "{doc}");
    let end = start + lines[start..].iter().position(|l| *l == "//! ```").unwrap();
    lines[start..end]
        .iter()
        .map(|l| {
            l.strip_prefix("//! ")
                .unwrap_or(l.strip_prefix("//!").unwrap())
                .to_owned()
        })
        .collect()
}

#[test]
fn the_docs_show_the_compiled_examples() {
    for (doc, example) in [
        (
            "../monobank-personal/src/webhook/mod.rs",
            "personal_by_hand",
        ),
        (
            "../monobank-acquiring/src/webhook/mod.rs",
            "acquiring_by_hand",
        ),
        (
            "../monobank-installment/src/webhook.rs",
            "installment_by_hand",
        ),
    ] {
        assert_eq!(
            shown(doc),
            region(example),
            "{doc} and examples/{example}.rs"
        );
    }
}

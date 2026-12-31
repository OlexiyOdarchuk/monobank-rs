//! The relay's `errCode`s and the ones core knows not to report as the bank's are the same.

use std::collections::BTreeSet;
use std::path::Path;

/// The texts in capitals (`"KEY_FULL"`) of the relay's code, its tests and comments left out.
fn codes(dir: &Path, found: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        if name == "tests" || name == "tests.rs" {
            continue;
        }
        if path.is_dir() {
            codes(&path, found);
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        let source = source.split("mod tests {").next().unwrap();
        for line in source.lines().filter(|l| !l.trim_start().starts_with("//")) {
            found.extend(
                line.split('"')
                    .skip(1)
                    .step_by(2)
                    .filter(|text| {
                        text.len() > 4
                            && !text.starts_with("CARGO_")
                            && text.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                    })
                    .map(str::to_owned),
            );
        }
    }
}

#[test]
fn core_knows_every_code_of_the_relay() {
    let mut found = BTreeSet::new();
    let relay = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/webhook/relay");
    codes(&relay, &mut found);
    let known: BTreeSet<String> = monobank_core::report::RELAY_CODES.map(str::to_owned).into();
    // A new code belongs in `RELAY_CODES` and in the table of plans/webhook-relay.md.
    assert_eq!(found, known);
}

//! The category of every code from 0 to 10000 against `tests/data/mcc-golden.txt`.
//!
//! The Go SDK commits the same file: the relay filter protocol (`plans/webhook-relay.md`)
//! matches by category name, so both tables change together or not at all. Each line is
//! `start end Category`, both ends included.

use monobank_types::Mcc;

#[test]
fn every_code_has_the_category_of_the_shared_table() {
    let mut next = 0_u16;
    for line in include_str!("data/mcc-golden.txt").lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [start, end, category] = fields[..] else {
            panic!("not `start end Category`: {line:?}");
        };
        let (start, end): (u16, u16) = (start.parse().unwrap(), end.parse().unwrap());
        // No code is skipped or listed twice.
        assert_eq!(start, next, "{line:?}");
        assert!(end >= start, "{line:?}");
        for code in start..=end {
            assert_eq!(Mcc::new(code).category().as_str(), category, "code {code}");
        }
        next = end + 1;
    }
    assert_eq!(next, 10_001, "the table ends at 10000");
}

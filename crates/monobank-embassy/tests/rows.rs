//! Checks arbitrary splits against `serde_json`.
use monobank_embassy::Rows;
use proptest::prelude::*;
use serde_json::Value;

fn split(bytes: &[u8], size: usize) -> Option<Vec<Value>> {
    let mut rows = Rows::new(4096);
    let mut result = Vec::new();
    for chunk in bytes.chunks(size) {
        rows.feed(chunk, |row| {
            result.push(serde_json::from_slice(row)?);
            Ok(())
        })
        .ok()?;
    }
    rows.finish().ok()?;
    Some(result)
}

#[test]
fn nested_and_escaped() {
    let data = br#" [ {"a":[",]","\"","\\"]}, null, true, -1.2e3, [], "x" ] "#;
    let expected = serde_json::from_slice::<Vec<Value>>(data).unwrap();
    for size in 1..=4096 {
        assert_eq!(split(data, size).as_ref(), Some(&expected));
    }
    for invalid in [
        "", "[", "[,", "[1,]", "[,1]", "[1,,2]", "[[]", "[]x", "[] []", "[1 2]",
    ] {
        assert!(split(invalid.as_bytes(), 1).is_none());
    }
    let mut rows = Rows::new(2);
    assert!(rows.feed(b"[123]", |_| Ok(())).is_err());
}

proptest! {
    #[test]
    fn like_serde(values in prop::collection::vec(".{0,32}",0..20), size in 1..4097usize) {
        let data=serde_json::to_vec(&values).unwrap();
        prop_assert_eq!(split(&data,size),serde_json::from_slice(&data).ok());
    }
}

#[test]
fn positional_array_is_one_element_and_does_not_match_the_summary_layout() {
    use monobank_embassy::StatementSummary;
    // A sequence that serde can read as a full statement has a description
    // where a positional summary would expect the account amount.
    let input = br#"[["tx1",1552392228,"private",7997,7997,true,-95000,-2300,840,0,0,100500,null,null,null,null,null,null]]"#;
    let mut parser = Rows::new(8192);
    let mut count = 0;
    for chunk in input.chunks(7) {
        parser
            .feed(chunk, |row| {
                count += 1;
                assert!(serde_json::from_slice::<StatementSummary>(row).is_err());
                Ok(())
            })
            .unwrap();
    }
    parser.finish().unwrap();
    assert_eq!(count, 1);
}

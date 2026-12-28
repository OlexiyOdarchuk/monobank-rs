#![no_main]
use libfuzzer_sys::fuzz_target;
use monobank_embassy::{Rows, StatementSummary, personal::StatementItem};
use serde_json::Value;

fuzz_target!(|data: &[u8]| {
    let mut parser = Rows::new(data.len());
    let mut rows = Vec::<Value>::new();
    let result = data
        .chunks(7)
        .try_for_each(|chunk| {
            parser.feed(chunk, |row| {
                let value = serde_json::from_slice::<Value>(row)?;
                let compact = serde_json::from_slice::<StatementSummary>(row);
                // Only objects have named fields. Serde can also read a struct
                // positionally, but the two layouts have different positions.
                if value.is_object()
                    && let Ok(full) = serde_json::from_slice::<StatementItem>(row)
                {
                    let compact = compact.unwrap();
                    assert_eq!(compact.id, full.id);
                    assert_eq!(compact.time, full.time);
                    assert_eq!(compact.amount, full.amount);
                    assert_eq!(compact.balance, full.balance);
                    assert_eq!(compact.hold, full.hold);
                }
                rows.push(value);
                Ok(())
            })
        })
        .and_then(|()| parser.finish());
    // Parsing the outer array consumes one more level of serde's recursion limit.
    if let Ok(expected) = serde_json::from_slice::<Vec<Value>>(data) {
        assert!(result.is_ok());
        assert_eq!(rows, expected);
    }
});

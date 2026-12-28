#![no_main]
use libfuzzer_sys::fuzz_target;
use monobank_embassy::Rows;
use serde_json::Value;

fuzz_target!(|data: &[u8]| {
    let mut parser = Rows::new(data.len());
    let mut rows = Vec::<Value>::new();
    let result = data
        .chunks(7)
        .try_for_each(|chunk| {
            parser.feed(chunk, |row| {
                rows.push(serde_json::from_slice(row)?);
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

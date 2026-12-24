//! `monobank_acquiring::webhook::parse` on any body: no panic, and `Debug` of what it
//! reads does not panic either.

#![no_main]

use libfuzzer_sys::fuzz_target;
use monobank_acquiring::webhook::parse;

fuzz_target!(|body: &[u8]| {
    if let Ok(invoice) = parse(body) {
        let _ = format!("{invoice:?}");
    }
});

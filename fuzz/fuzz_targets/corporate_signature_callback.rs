//! `monobank_corporate::signature::parse_callback` (the monoКЕП callback, which carries
//! no signature) on any body: no panic, and `Debug` of what it reads does not panic.

#![no_main]

use libfuzzer_sys::fuzz_target;
use monobank_corporate::signature::parse_callback;

fuzz_target!(|body: &[u8]| {
    if let Ok(callback) = parse_callback(body) {
        let _ = format!("{callback:?}");
    }
});

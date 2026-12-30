//! A guarantee letter from outside: `extract_pdf` on any bytes does not panic, and
//! what it returns is a PDF no longer than the letter.

#![no_main]

use libfuzzer_sys::fuzz_target;
use monobank_installment::guarantee::extract_pdf;

fuzz_target!(|letter: &[u8]| {
    if let Ok(pdf) = extract_pdf(letter) {
        assert!(pdf.starts_with(b"%PDF"), "not a PDF");
        assert!(pdf.len() <= letter.len(), "longer than the letter");
    }
});

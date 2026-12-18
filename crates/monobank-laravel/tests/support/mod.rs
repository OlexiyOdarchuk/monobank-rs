//! What the test files of this crate share. Each file is its own crate and includes this
//! with `mod support;`.

/// Every `MONOBANK_*` variable the package reads. A test app sets each to `null` (which
/// reads as no value) before it sets its own, so a developer's environment does not change
/// the results.
pub(crate) const VARIABLES: [&str; 8] = [
    "MONOBANK_PERSONAL_TOKEN",
    "MONOBANK_ACQUIRING_TOKEN",
    "MONOBANK_ACQUIRING_TEST_TOKEN",
    "MONOBANK_BUSINESS_TOKEN",
    "MONOBANK_INSTALLMENT_STORE_ID",
    "MONOBANK_INSTALLMENT_SECRET",
    "MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET",
    "MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET",
];

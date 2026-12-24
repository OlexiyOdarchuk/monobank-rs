//! A body the SDK could not read, as `UnparsedEvent` keeps it, and its report of
//! undocumented behaviour: no panic, and the prefilled issue link stays within its
//! 6144-byte bound whatever the body.

#![no_main]

use libfuzzer_sys::fuzz_target;
use monobank_personal::webhook::UnparsedEvent;

fuzz_target!(|body: &[u8]| {
    let event = UnparsedEvent::from_body(body);
    let _ = format!("{event:?}");
    let report = event.report();
    assert!(
        report.issue_url().len() <= 6144,
        "the issue link is {} bytes",
        report.issue_url().len()
    );
});

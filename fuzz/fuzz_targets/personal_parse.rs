//! `monobank_personal::webhook::parse` on any body: no panic, and an event it reads goes
//! through its serde form (#102) and comes back equal.

#![no_main]

use libfuzzer_sys::fuzz_target;
use monobank_core::webhook::DedupKey as _;
use monobank_personal::webhook::{WebhookEvent, parse};

fuzz_target!(|body: &[u8]| {
    let Ok(event) = parse(body) else {
        return;
    };
    let _ = event.dedup_key();
    let _ = format!("{event:?}");
    let text = serde_json::to_string(&event).expect("an event is written");
    let back: WebhookEvent = serde_json::from_str(&text).expect("its form is read back");
    assert_eq!(back, event, "the serde form changed the event");
    let value = serde_json::to_value(&event).expect("an event is written as a value");
    let back: WebhookEvent = serde_json::from_value(value).expect("the value is read back");
    assert_eq!(back, event, "the value form changed the event");
});

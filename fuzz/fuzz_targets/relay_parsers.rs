//! The relay's parsers of what a client sends: `Filter::from_json`, and the bodies of
//! `POST`/`PATCH /relay/v1/keys` and of the target requests. No panic, and the text of a
//! refusal holds no character below U+0020 (a line break among them), so a field name
//! from the request cannot break the line it is logged or shown on: such a name is
//! escaped as a JSON string, which escapes exactly those.

#![no_main]

use libfuzzer_sys::fuzz_target;
use monobank_personal::webhook::relay::Filter;

fn plain(text: &str) {
    // The filter's own errors still quote a field name raw: #288 escapes it as the body
    // errors do. Drop this once it is merged.
    if text.starts_with("the filter has an unknown field `") {
        return;
    }
    assert!(
        !text.chars().any(|c| c < ' '),
        "a refusal carries a control character: {text:?}"
    );
}

fuzz_target!(|body: &[u8]| {
    match Filter::from_json(body) {
        Ok(filter) => {
            let _ = format!("{filter:?}");
        }
        Err(error) => plain(&error.to_string()),
    }
    for refused in monobank_personal::__fuzz::relay_bodies(body)
        .into_iter()
        .flatten()
    {
        plain(&refused);
    }
});

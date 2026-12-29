//! A webhook body as text, for the relay and for the reason of an
//! [`UnparsedEvent`](super::UnparsedEvent), without I/O.

use alloc::borrow::Cow;

use serde::Deserialize as _;
use serde::de::IgnoredAny;

use crate::prelude::*;

/// Stands for a run of bytes that are not UTF-8: a lone surrogate between two NULs,
/// so it can never pair with an escape next to it, and the string holding it never
/// reads as text.
const NOT_UTF8: &str = r"\u0000\ud800\u0000";

/// The body as text, or `None` when it breaks the syntax of RFC 8259.
///
/// The syntax is checked first, for every body: the reading below takes keys as
/// bytes, which `serde_json` does not check for control characters. Bytes that are not
/// UTF-8 can then only be inside strings (outside them the grammar is ASCII), so each
/// invalid sequence is replaced by [`NOT_UTF8`]: the structure stays as it was, a
/// skipped string with one changes nothing, and a read one is missing. That copy is at
/// worst about 18 times the body (an 18-byte marker per invalid byte), linear in its
/// size; a body that is UTF-8 is not copied.
pub(crate) fn body_text(body: &[u8]) -> Option<Cow<'_, str>> {
    // Syntax only: skipping checks neither UTF-8, nor the code points of escapes,
    // nor the depth.
    let mut deserializer = serde_json::Deserializer::from_slice(body);
    IgnoredAny::deserialize(&mut deserializer).ok()?;
    deserializer.end().ok()?;
    if let Ok(text) = core::str::from_utf8(body) {
        return Some(Cow::Borrowed(text));
    }
    let mut text = String::with_capacity(body.len());
    for chunk in body.utf8_chunks() {
        text.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            text.push_str(NOT_UTF8);
        }
    }
    Some(Cow::Owned(text))
}

//! Random identifiers: idempotency keys and request ids (UUID v4).

use alloc::borrow::ToOwned;
use alloc::string::String;
use core::fmt;
use core::str::FromStr;

use crate::error::{Error, Result};

/// A key that makes a mutating request safe to repeat (`Idempotency-Key` header).
///
/// The bank remembers the key with the result: a second request with the same key
/// returns the first result instead of, say, paying twice. With a key the SDK retries
/// the request after a network error or a 5xx (see
/// [`RetryPolicy`](crate::RetryPolicy)); without one it never does.
///
/// Make one key per operation, and **keep it until you know the outcome**: if your
/// process dies between sending and getting the answer, send the same operation again
/// with the same key. Store it with the operation (for example in the row of your
/// payout) as text, and read it back with [`parse`](str::parse).
///
/// [`new`] makes a random UUID v4, which is what corp-api recommends. A key of
/// your own (an order number, say) is read with [`parse`](str::parse): corp-api's
/// payment endpoint (`POST /ext/v1/payment/prepare`, spec `1.0.2`) defines the header
/// as `type: string`, `minLength: 3`, `maxLength: 256`, and says: "Алгоритм створення
/// такого ключа клієнт реалізує на свій розсуд, але зі своєї сторони рекомендуємо
/// використовувати UUID v4". The salary registry endpoints declare `format: uuid`:
/// use [`new`] there.
///
/// ```
/// use monobank_core::IdempotencyKey;
///
/// # fn main() -> Result<(), monobank_core::Error> {
/// let key = IdempotencyKey::new()?;
/// let stored = key.to_string(); // save with the operation
///
/// // After a restart: the same operation, the same key.
/// let again: IdempotencyKey = stored.parse()?;
/// assert_eq!(key, again);
/// # Ok(())
/// # }
/// ```
///
#[cfg_attr(feature = "std", doc = "[`new`]: Self::new")]
#[cfg_attr(
    not(feature = "std"),
    doc = docs_rs_link!("`new`", "struct.IdempotencyKey.html#method.new")
)]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    /// A new random key (UUID v4).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] if the operating system's random number generator
    /// fails, which on supported systems does not happen in practice.
    #[cfg(feature = "std")]
    pub fn new() -> Result<Self> {
        uuid_v4().map(Self)
    }

    /// A key (UUID v4) from 16 random bytes, for a device without the operating
    /// system's generator: take them from the chip's random number generator.
    #[must_use]
    pub fn from_random_bytes(bytes: [u8; 16]) -> Self {
        Self(format_uuid_v4(bytes))
    }

    /// The key as sent in the header.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for IdempotencyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for IdempotencyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("IdempotencyKey").field(&self.0).finish()
    }
}

/// The bounds of corp-api's `idempotency-key` (`minLength: 3`, `maxLength: 256`).
const MIN_KEY_LEN: usize = 3;
const MAX_KEY_LEN: usize = 256;

impl FromStr for IdempotencyKey {
    type Err = Error;

    /// Reads a key: any text of 3 to 256 characters, the length corp-api allows,
    /// without whitespace at its ends (HTTP would drop it) or control characters. Kept
    /// exactly as given and sent as its UTF-8 bytes, so a key stored with a space or
    /// in Cyrillic still repeats the same request.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] for a shorter or longer key, one with a control
    /// character, or one that starts or ends with whitespace.
    fn from_str(s: &str) -> Result<Self> {
        if (MIN_KEY_LEN..=MAX_KEY_LEN).contains(&s.chars().count())
            && s.trim() == s
            && !s.chars().any(char::is_control)
        {
            Ok(Self(s.to_owned()))
        } else {
            Err(Error::invalid(
                "an idempotency key must be 3 to 256 characters, with no control characters and no \
                 whitespace at its ends",
            ))
        }
    }
}

/// A random UUID v4 in lowercase hyphenated form, for request ids (`X-Request-Id`,
/// `X-Request-ID`).
///
/// # Errors
///
/// [`Error::InvalidRequest`] if the operating system's random number generator fails.
#[doc(hidden)]
#[cfg(feature = "std")]
pub fn uuid_v4() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|_| Error::invalid("the system random number generator failed"))?;
    Ok(format_uuid_v4(bytes))
}

/// Sets the version (4) and variant (RFC 9562: `10`) bits and formats the bytes.
fn format_uuid_v4(mut bytes: [u8; 16]) -> String {
    if let Some(b) = bytes.get_mut(6) {
        *b = (*b & 0x0f) | 0x40;
    }
    if let Some(b) = bytes.get_mut(8) {
        *b = (*b & 0x3f) | 0x80;
    }
    let mut out = String::with_capacity(36);
    for (i, b) in bytes.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        out.push(hex_digit(b >> 4));
        out.push(hex_digit(b & 0x0f));
    }
    out
}

fn hex_digit(nibble: u8) -> char {
    char::from_digit(u32::from(nibble), 16).unwrap_or('0')
}

/// Whether `text` has the form of a UUID (`format: uuid`, RFC 9562): 8-4-4-4-12
/// hexadecimal digits, in either case; no braces, no `urn:uuid:` prefix.
#[doc(hidden)]
#[must_use]
pub fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// Whether an answer about `answered` is about the `asked` id. Two UUIDs are compared
/// without letter case, which RFC 9562 gives no meaning; any other id as it is written.
#[doc(hidden)]
#[must_use]
pub fn is_same_id(asked: &str, answered: &str) -> bool {
    asked == answered
        || (is_uuid(asked) && is_uuid(answered) && asked.eq_ignore_ascii_case(answered))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn version_and_variant_bits() {
        for bytes in [[0u8; 16], [0xff; 16]] {
            let s = format_uuid_v4(bytes);
            assert_eq!(s.as_bytes()[14], b'4', "{s}");
            assert!(matches!(s.as_bytes()[19], b'8' | b'9' | b'a' | b'b'), "{s}");
        }
        assert_eq!(
            format_uuid_v4([0u8; 16]),
            "00000000-0000-4000-8000-000000000000"
        );
        assert_eq!(
            format_uuid_v4([0xff; 16]),
            "ffffffff-ffff-4fff-bfff-ffffffffffff"
        );
    }

    #[test]
    fn format() {
        let s = uuid_v4().unwrap();
        assert!(is_uuid(&s), "{s}");
        assert_eq!(s, s.to_ascii_lowercase());
        assert_eq!(s.as_bytes()[14], b'4');
        assert!(matches!(s.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
    }

    #[test]
    fn letter_case_matters_only_outside_a_uuid() {
        let uuid = "fa4a8249-336e-4e6d-9b85-79bc8be62377";
        let capitals = uuid.to_ascii_uppercase();
        assert!(is_same_id(uuid, uuid) && is_same_id("Order-1", "Order-1"));
        assert!(is_same_id(uuid, &capitals) && is_same_id(&capitals, uuid));
        for (asked, answered) in [
            ("Order-1", "order-1"),
            (uuid, "fa4a8249-336e-4e6d-9b85-79bc8be62378"),
            (uuid, ""),
            // 36 characters, no hyphens where a UUID has them.
            (
                "a000000000000000000000000000000000-1",
                "A000000000000000000000000000000000-1",
            ),
            (
                "a00000000000000000000000000000000001",
                "A00000000000000000000000000000000001",
            ),
        ] {
            assert!(!is_same_id(asked, answered), "{asked} {answered}");
        }
    }

    #[test]
    fn unique() {
        let keys: HashSet<String> = (0..10_000).map(|_| uuid_v4().unwrap()).collect();
        assert_eq!(keys.len(), 10_000);
    }

    #[test]
    fn parse_round_trip() {
        let key = IdempotencyKey::new().unwrap();
        let parsed: IdempotencyKey = key.to_string().parse().unwrap();
        assert_eq!(key, parsed);
        // Kept as given, not normalised: the bank compares the exact text.
        let upper: IdempotencyKey = "0B6F4E3A-5C2D-4F8E-9A1B-3C4D5E6F7A8B".parse().unwrap();
        assert_eq!(upper.as_str(), "0B6F4E3A-5C2D-4F8E-9A1B-3C4D5E6F7A8B");
    }

    #[test]
    fn parse_accepts_what_corp_api_allows() {
        let max = "~".repeat(256);
        // Counted in characters, not bytes: 256 Cyrillic letters are 512 bytes.
        let cyrillic = "ж".repeat(256);
        for good in [
            "abc",
            "order-42/2026",
            "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~",
            "has space",
            "замовлення 42 / №7",
            "a\u{a0}b",
            "жук",
            max.as_str(),
            cyrillic.as_str(),
        ] {
            let key: IdempotencyKey = good.parse().unwrap();
            assert_eq!(key.as_str(), good);
        }
        let too_long = "a".repeat(257);
        let too_long_cyrillic = "ж".repeat(257);
        for bad in [
            "",
            "ab",
            "жі",
            too_long.as_str(),
            too_long_cyrillic.as_str(),
            " abc",
            "abc ",
            "   ",
            "\u{a0}abc",
            "abc\u{2028}",
            "tab\there",
            "new\nline",
            "cr\rhere",
            "nul\0here",
            "del\u{7f}here",
            "c1\u{85}here",
        ] {
            assert!(bad.parse::<IdempotencyKey>().is_err(), "{bad:?}");
        }
    }
}

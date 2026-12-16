//! Random identifiers: idempotency keys and request ids (UUID v4).

use std::fmt;
use std::str::FromStr;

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
/// The key is a random UUID v4, which is what corp-api recommends.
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
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    /// A new random key (UUID v4).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] if the operating system's random number generator
    /// fails, which on supported systems does not happen in practice.
    pub fn new() -> Result<Self> {
        uuid_v4().map(Self)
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

impl FromStr for IdempotencyKey {
    type Err = Error;

    /// Reads a stored key: a UUID in its usual form (`8-4-4-4-12` hex digits), of any
    /// version, so keys made elsewhere work too. Stored in lowercase.
    fn from_str(s: &str) -> Result<Self> {
        if is_uuid(s) {
            Ok(Self(s.to_ascii_lowercase()))
        } else {
            Err(Error::invalid(
                "an idempotency key must be a UUID such as 0b6f4e3a-5c2d-4f8e-9a1b-3c4d5e6f7a8b",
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

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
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
    fn unique() {
        let keys: HashSet<String> = (0..10_000).map(|_| uuid_v4().unwrap()).collect();
        assert_eq!(keys.len(), 10_000);
    }

    #[test]
    fn parse_round_trip() {
        let key = IdempotencyKey::new().unwrap();
        let parsed: IdempotencyKey = key.to_string().parse().unwrap();
        assert_eq!(key, parsed);
        let upper: IdempotencyKey = "0B6F4E3A-5C2D-4F8E-9A1B-3C4D5E6F7A8B".parse().unwrap();
        assert_eq!(upper.as_str(), "0b6f4e3a-5c2d-4f8e-9a1b-3c4d5e6f7a8b");
        for bad in [
            "",
            "abc",
            "0b6f4e3a5c2d4f8e9a1b3c4d5e6f7a8b",
            "0b6f4e3a-5c2d-4f8e-9a1b-3c4d5e6f7a8g",
        ] {
            assert!(bad.parse::<IdempotencyKey>().is_err(), "{bad}");
        }
    }
}

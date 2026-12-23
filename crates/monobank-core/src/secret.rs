//! A string that must not end up in logs.

use alloc::boxed::Box;
use alloc::string::String;
use core::convert::Infallible;
use core::fmt;
use core::str::FromStr;

/// A secret value: an API token, a signing key, an HMAC secret.
///
/// `Secret` keeps a credential from leaking by accident: its [`Debug`](fmt::Debug)
/// prints `***`, and it has no [`Display`](fmt::Display), so `{}` does not compile and
/// `tracing::debug!(?client)` does not show the token. The value is read only through
/// [`expose_secret`](Secret::expose_secret), which is easy to find in a review.
///
/// It is built from a `String` or `&str`, deserializes from a string and parses with
/// [`FromStr`] (which never fails), so it can sit in your configuration struct as is,
/// whether that is read by serde or from environment variables.
///
/// ```
/// use monobank_core::Secret;
///
/// let token = Secret::from("uXyZ-very-secret");
/// assert_eq!(format!("{token:?}"), "***");
/// assert_eq!(token.expose_secret(), "uXyZ-very-secret");
/// ```
#[derive(Clone)]
pub struct Secret(Box<str>);

impl Secret {
    /// Wraps a secret value.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into().into_boxed_str())
    }

    /// Returns the secret value. Call it only where the value is sent or used.
    #[must_use]
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    /// Whether the value is empty, which no API accepts as a credential.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

impl From<String> for Secret {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for Secret {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

/// Never fails: any text is a secret. An infallible parse also means a configuration
/// loader that reports bad values with the text it read never gets one to quote.
impl FromStr for Secret {
    type Err = Infallible;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Ok(Self::new(value))
    }
}

impl<'de> serde::Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_the_value() {
        let s = Secret::new("token-123");
        assert_eq!(format!("{s:?}"), "***");
        assert_eq!(format!("{:?}", Some(&s)), "Some(***)");
        assert_eq!(s.expose_secret(), "token-123");
    }

    #[test]
    fn deserializes_from_a_string() {
        let s: Secret = serde_json::from_str(r#""abc""#).unwrap();
        assert_eq!(s.expose_secret(), "abc");
        assert!(!s.is_empty());
        assert!(Secret::from("").is_empty());
    }

    #[test]
    fn parses_any_text() {
        let s: Secret = "abc".parse().unwrap();
        assert_eq!(s.expose_secret(), "abc");
        assert!("".parse::<Secret>().unwrap().is_empty());
    }
}

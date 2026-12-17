//! `Debug` output without personal data.

use std::fmt;

use monobank_core::reqwest::Url;

/// Stands in for a value with personal data (a phone, an e-mail, a signature).
pub(crate) struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// A name as its first letter and `***`: enough to tell two people apart in a log.
pub(crate) struct Initial<'a>(pub(crate) &'a str);

impl fmt::Debug for Initial<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(first) = self.0.chars().next() {
            write!(f, "{first}")?;
        }
        f.write_str("***")
    }
}

/// A URL as its origin and `/***`: the path of a callback URL is often its only secret.
pub(crate) struct UrlOrigin<'a>(pub(crate) &'a str);

impl fmt::Debug for UrlOrigin<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match Url::parse(self.0) {
            Ok(url) if url.has_host() => {
                write!(f, "{}/***", url.origin().ascii_serialization())
            }
            _ if self.0.is_empty() => f.write_str("\"\""),
            _ => f.write_str("***"),
        }
    }
}

/// The size of a large value (a logo) instead of the value.
pub(crate) struct Len(pub(crate) usize);

impl fmt::Debug for Len {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes>", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks() {
        assert_eq!(format!("{:?}", Initial("Шевченко Роман")), "Ш***");
        assert_eq!(format!("{:?}", Initial("")), "***");
        assert_eq!(format!("{:?}", Redacted), "***");
        assert_eq!(
            format!("{:?}", UrlOrigin("https://example.com/mono/s3cret?k=v")),
            "https://example.com/***"
        );
        assert_eq!(format!("{:?}", UrlOrigin("not a url")), "***");
        assert_eq!(format!("{:?}", UrlOrigin("")), "\"\"");
        assert_eq!(format!("{:?}", Len(3)), "<3 bytes>");
    }
}

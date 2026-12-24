//! `Debug` output without personal data.

use std::fmt;

use url::Url;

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
/// A scheme with no origin of its own (`monobank://`) shows only the scheme, as
/// `monobank://***`.
pub(crate) struct UrlOrigin<'a>(pub(crate) &'a str);

impl fmt::Debug for UrlOrigin<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match Url::parse(self.0) {
            Ok(url) => {
                // Only http(s), ws(s) and ftp have a host:port origin; any other
                // scheme's is opaque and would print as `null`.
                let origin = url.origin();
                if origin.is_tuple() {
                    write!(f, "{}/***", origin.ascii_serialization())
                } else {
                    write!(f, "{}://***", url.scheme())
                }
            }
            Err(_) if self.0.is_empty() => f.write_str("\"\""),
            Err(_) => f.write_str("***"),
        }
    }
}

/// `Some(***)` or `None`: shows whether an optional value is there, not what it is.
pub(crate) fn redact_opt<T>(value: Option<&T>) -> Option<Redacted> {
    value.map(|_| Redacted)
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

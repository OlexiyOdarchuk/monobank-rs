//! `Debug` output without personal data.

use core::fmt;

#[cfg(feature = "std")]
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

// Without `std` there is no URL parser here (`url` does not build for every chip), so
// the whole URL is hidden.
#[cfg(not(feature = "std"))]
impl fmt::Debug for UrlOrigin<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("\"\"")
        } else {
            f.write_str("***")
        }
    }
}

#[cfg(feature = "std")]
impl fmt::Debug for UrlOrigin<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match Url::parse(self.0) {
            // http(s), ws(s) and ftp: scheme, host and port.
            Ok(url) if url.origin().is_tuple() => {
                write!(f, "{}/***", url.origin().ascii_serialization())
            }
            // An app's own scheme (`myapp://`) has an opaque origin (`null`), and its
            // "host" or path can carry anything: the scheme only. Without `//` after
            // the colon the "scheme" may be a user name of a mistyped URL
            // (`ivan:secret@host`), so nothing is shown.
            Ok(url) if has_authority(self.0, url.scheme()) => {
                write!(f, "{}://***", url.scheme())
            }
            _ if self.0.is_empty() => f.write_str("\"\""),
            _ => f.write_str("***"),
        }
    }
}

#[cfg(feature = "std")]
/// Whether `text` is `scheme://...`: the parser lowercases the scheme, and ASCII case
/// does not change its length.
fn has_authority(text: &str, scheme: &str) -> bool {
    text.get(scheme.len()..)
        .is_some_and(|rest| rest.starts_with("://"))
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
    fn initials_hide_single_characters() {
        for (name, shown) in [("", "***"), ("A", "***"), ("Ї", "***"), ("Їж", "Ї***")] {
            assert_eq!(format!("{:?}", Initial(name)), shown);
        }
    }

    /// The same cases in every API crate: the origin of an http(s) URL, the scheme of
    /// an app URL with `//`, nothing of anything else.
    #[test]
    #[cfg(feature = "std")]
    fn url_origin_cases() {
        for (url, shown) in [
            (
                "https://e.example:8443/s3cret?order=1042#x",
                "https://e.example:8443/***",
            ),
            ("http://ivan:secret@e.example/p", "http://e.example/***"),
            ("", "\"\""),
            ("not a url", "***"),
            ("mailto:ivan@e.example", "***"),
            ("myapp://shop/x", "myapp://***"),
            ("HTTPS://Shop.Example:443/x", "https://shop.example/***"),
            ("https:x", "***"),
            ("https:/x/y", "***"),
            ("https:///x/y", "***"),
            ("http:///x", "***"),
            ("blob:https://h/x", "***"),
            ("file:///etc/passwd", "***"),
            ("MyApp://pay/1042?code=77", "myapp://***"),
            ("myapp:done", "***"),
            // A mistyped URL: its "scheme" is a user name.
            ("ivan:secret@host.example", "***"),
        ] {
            assert_eq!(format!("{:?}", UrlOrigin(url)), shown, "{url}");
        }
    }

    #[test]
    fn masks() {
        assert_eq!(format!("{:?}", Initial("Шевченко Роман")), "Ш***");
        assert_eq!(format!("{:?}", Initial("")), "***");
        assert_eq!(format!("{:?}", Redacted), "***");
        #[cfg(feature = "std")]
        assert_eq!(
            format!("{:?}", UrlOrigin("https://example.com/mono/s3cret?k=v")),
            "https://example.com/***"
        );
        #[cfg(not(feature = "std"))]
        assert_eq!(
            format!("{:?}", UrlOrigin("https://example.com/mono/s3cret?k=v")),
            "***"
        );
        assert_eq!(format!("{:?}", UrlOrigin("not a url")), "***");
        assert_eq!(format!("{:?}", UrlOrigin("")), "\"\"");
        assert_eq!(format!("{:?}", Len(3)), "<3 bytes>");
    }
}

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
        let mut chars = self.0.chars();
        if let (Some(first), Some(_)) = (chars.next(), chars.next()) {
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
        // Parsing alone can turn a path into a host (https:///x) or lift a nested
        // origin out of a blob URL. Require the authority in the original text.
        if let Ok(url) = Url::parse(self.0)
            && let Some((scheme, rest)) = self.0.split_once("://")
            && scheme.eq_ignore_ascii_case(url.scheme())
            && !rest.is_empty()
            && !rest.starts_with(['/', '\\', '\t', '\r', '\n'])
        {
            let origin = url.origin();
            if origin.is_tuple() {
                return write!(f, "{}/***", origin.ascii_serialization());
            }
            // An app URL can carry personal data even in its host.
            return write!(f, "{}://***", url.scheme());
        }
        if self.0.is_empty() {
            f.write_str("\"\"")
        } else {
            f.write_str("***")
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

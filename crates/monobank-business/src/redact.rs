//! `Debug` output without personal data, card numbers or secrets.

use core::fmt;

use crate::prelude::*;
#[cfg(feature = "std")]
use url::Url;

/// Stands in for a value with personal data (a tax number, a payment purpose, a
/// salary) in `Debug`, so `tracing::debug!(?row)` does not write it to a log.
pub(crate) struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// `Some(***)` or `None`: shows whether an optional value is there, not what it is.
pub(crate) fn redact_opt<T>(value: Option<&T>) -> Option<Redacted> {
    value.map(|_| Redacted)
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

/// [`Initial`] of an optional name.
pub(crate) fn initial_opt(value: Option<&String>) -> Option<Initial<'_>> {
    value.map(|name| Initial(name))
}

/// The first `head` and the last 4 characters of a value, `***` between: an IBAN as
/// country and last 4. A value too short to hide anything becomes `***`.
pub(crate) struct Ends<'a> {
    pub(crate) value: &'a str,
    pub(crate) head: usize,
}

impl fmt::Debug for Ends<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const TAIL: usize = 4;
        let count = self.value.chars().count();
        if count <= self.head + TAIL {
            return f.write_str("***");
        }
        let head: String = self.value.chars().take(self.head).collect();
        let tail: String = self.value.chars().skip(count - TAIL).collect();
        write!(f, "{head}***{tail}")
    }
}

/// A card number for `Debug`: its last four digits (`***1111`), as a card mask is
/// shown elsewhere in the SDK, or `***` for a value too short to be a card number.
pub(crate) struct PanMask<'a>(pub(crate) &'a str);

impl fmt::Debug for PanMask<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pan = self.0;
        // Fewer than 13 characters is no card number; its last four would be a third
        // of it.
        match pan.get(pan.len().saturating_sub(4)..) {
            Some(tail) if pan.len() >= 13 && pan.is_ascii() => write!(f, "***{tail}"),
            _ => f.write_str("***"),
        }
    }
}

/// A URL as its origin and `/***`: the path of a webhook URL may hold a secret. A
/// scheme with no origin of its own (`myapp://`) shows only the scheme, as
/// `myapp://***`.
#[cfg(feature = "std")]
pub(crate) struct UrlOrigin<'a>(pub(crate) &'a str);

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_hide_single_characters() {
        for (name, shown) in [("", "***"), ("A", "***"), ("Ї", "***"), ("Їж", "Ї***")] {
            assert_eq!(format!("{:?}", Initial(name)), shown);
        }
    }

    #[test]
    fn iban_mask_boundaries() {
        for (iban, shown) in [
            ("UA12345", "Iban(***)"),
            ("UA123456", "Iban(***)"),
            ("UA1234567", "Iban(UA***4567)"),
            ("UA123Ї4567", "Iban(***)"),
        ] {
            assert_eq!(format!("{:?}", crate::Iban::new(iban)), shown);
        }
    }

    #[test]
    fn card_mask_boundaries() {
        for (card, shown) in [
            ("12345", "MaskedPan(***)"),
            ("123456", "MaskedPan(***)"),
            ("1234567", "MaskedPan(***)"),
            ("12Ї34567", "MaskedPan(***)"),
        ] {
            assert_eq!(format!("{:?}", crate::MaskedPan::new(card)), shown);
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
        assert_eq!(format!("{:?}", Initial("Петренко Петро")), "П***");
        assert_eq!(format!("{:?}", Initial("")), "***");
        let iban = Ends {
            value: "UA213223130000026007233566001",
            head: 2,
        };
        assert_eq!(format!("{iban:?}"), "UA***6001");
        let short = Ends {
            value: "UA1234",
            head: 2,
        };
        assert_eq!(format!("{short:?}"), "***");
        assert_eq!(format!("{:?}", redact_opt(Some(&1))), "Some(***)");
    }

    #[test]
    #[cfg(feature = "std")]
    fn url_origin_hides_the_path() {
        assert_eq!(
            format!(
                "{:?}",
                UrlOrigin("https://api.company.example/webhooks/s3cret")
            ),
            "https://api.company.example/***"
        );
        assert_eq!(format!("{:?}", UrlOrigin("not a url")), "***");
    }
}

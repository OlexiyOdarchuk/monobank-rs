//! `Debug` output without personal data.

use core::fmt;

use crate::prelude::*;

/// Stands in for a value with personal data (a name, an avatar URL) in `Debug`, so
/// `tracing::debug!(?jar)` does not write it to a log.
pub(crate) struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// A name as its first letter and `***`: enough to tell two clients apart in a log.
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

/// The first `head` and the last 4 characters of a value, `***` between: an IBAN as
/// country and last 4, a card mask as its last 4. A value too short to hide anything
/// becomes `***`.
pub(crate) struct Ends<'a> {
    pub(crate) value: &'a str,
    pub(crate) head: usize,
}

impl fmt::Debug for Ends<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const TAIL: usize = 4;
        let count = self.value.len();
        if !self.value.is_ascii() || count <= self.head + TAIL + 2 {
            return f.write_str("***");
        }
        let head: String = self.value.chars().take(self.head).collect();
        let tail: String = self.value.chars().skip(count - TAIL).collect();
        write!(f, "{head}***{tail}")
    }
}

/// A URL as its origin and `/***`: the path of a webhook URL is often its only secret.
/// Without `std`, `***`.
pub(crate) struct UrlOrigin<'a>(pub(crate) &'a str);

impl fmt::Debug for UrlOrigin<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(feature = "std")]
        // Parsing alone can turn a path into a host (https:///x) or lift a nested
        // origin out of a blob URL. Require the authority in the original text.
        if let Ok(url) = url::Url::parse(self.0)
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
            ("1234567", "MaskedPan(***4567)"),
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
        assert_eq!(format!("{:?}", Initial("Мазепа Іван")), "М***");
        assert_eq!(format!("{:?}", Initial("")), "***");
        let iban = Ends {
            value: "UA733220010000026201234567890",
            head: 2,
        };
        assert_eq!(format!("{iban:?}"), "UA***7890");
        let pan = Ends {
            value: "537541******1234",
            head: 0,
        };
        assert_eq!(format!("{pan:?}"), "***1234");
        let short = Ends {
            value: "UA1234",
            head: 2,
        };
        assert_eq!(format!("{short:?}"), "***");
        assert_eq!(
            format!(
                "{:?}",
                UrlOrigin("https://user:pw@example.com:8443/hook/s3cret?k=v")
            ),
            "https://example.com:8443/***"
        );
        assert_eq!(format!("{:?}", UrlOrigin("not a url /s3cret")), "***");
        assert_eq!(format!("{:?}", UrlOrigin("")), "\"\"");
    }
}

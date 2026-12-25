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
        if let Some(first) = self.0.chars().next() {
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
        let count = self.value.chars().count();
        if count <= self.head + TAIL {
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
        if let Ok(url) = url::Url::parse(self.0)
            && url.has_host()
        {
            return write!(f, "{}/***", url.origin().ascii_serialization());
        }
        // Without `std` there is no URL parser here, so the whole URL is hidden.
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

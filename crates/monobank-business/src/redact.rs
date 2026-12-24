//! `Debug` output without personal data, card numbers or secrets.

use std::fmt;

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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(format!("{:?}", PanMask("4149499324892051")), "***2051");
        assert_eq!(format!("{:?}", PanMask("4444****18")), "***");
        assert_eq!(
            format!(
                "{:?}",
                UrlOrigin("https://api.company.example/webhooks/s3cret")
            ),
            "https://api.company.example/***"
        );
        assert_eq!(format!("{:?}", UrlOrigin("not a url")), "***");
        assert_eq!(format!("{:?}", redact_opt(Some(&1))), "Some(***)");
    }
}

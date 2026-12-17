//! Checks of what the bank would refuse, before anything is sent.

use monobank_core::reqwest::Url;
use monobank_core::{Error, InvalidRequest, Result, ensure_secure_url};

pub(crate) fn invalid(message: impl Into<std::borrow::Cow<'static, str>>) -> Error {
    InvalidRequest::new(message).into()
}

/// A URL the bank sends something to, or sends the client to: absolute, with a host,
/// without a user name, password or fragment, `https` (plain `http` only to this
/// machine, for local tests). A query is allowed. Messages never quote the URL, which
/// often holds a secret.
pub(crate) fn url(url: &str, what: &'static str) -> Result<()> {
    let parsed =
        Url::parse(url).map_err(|_| invalid(format!("{what} is not a valid absolute URL")))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(invalid(format!("{what} must be https, with a host")));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid(format!(
            "{what} must not contain a user name or password"
        )));
    }
    if parsed.fragment().is_some() {
        return Err(invalid(format!("{what} must not have a fragment")));
    }
    ensure_secure_url(&parsed, false)
}

/// Text of `1..=max` characters (`min_one`) or `0..=max`.
pub(crate) fn text(value: &str, what: &'static str, max: usize, required: bool) -> Result<()> {
    if required && value.trim().is_empty() {
        return Err(invalid(format!("{what} is empty")));
    }
    if value.chars().count() > max {
        return Err(invalid(format!("{what} is longer than {max} characters")));
    }
    Ok(())
}

/// A phone as the bank takes it: 10 or 12 digits, no `+`, no spaces (`380671234567`).
pub(crate) fn phone(value: &str) -> Result<()> {
    if matches!(value.len(), 10 | 12) && value.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(invalid(
            "the phone must be 10 or 12 digits, without + or spaces (380671234567)",
        ))
    }
}

/// An e-mail address: something, `@`, a domain with a dot, no spaces. The bank checks
/// the rest.
pub(crate) fn email(value: &str) -> Result<()> {
    let ok = value.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty()
            && domain.contains('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && !domain.contains('@')
    }) && !value.chars().any(char::is_whitespace);
    if ok {
        Ok(())
    } else {
        Err(invalid("the e-mail address is not valid"))
    }
}

/// A logo: PNG or JPEG of at most `max` bytes. The bank also wants it square (within
/// 5 px), which is not checked here.
pub(crate) fn logo(bytes: &[u8], max: usize) -> Result<()> {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    const JPEG: &[u8] = b"\xff\xd8\xff";
    if !(bytes.starts_with(PNG) || bytes.starts_with(JPEG)) {
        return Err(invalid("the logo must be a PNG or JPEG image"));
    }
    if bytes.len() > max {
        return Err(invalid(format!(
            "the logo is larger than {} KB",
            max / 1024
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert!(url("https://example.com/cb?x=1", "u").is_ok());
        assert!(url("http://127.0.0.1:8080/cb", "u").is_ok());
        for bad in [
            "http://example.com/cb",
            "https://user:pw@example.com/",
            "https://example.com/#f",
            "ftp://example.com/",
            "/relative",
            "",
        ] {
            assert!(url(bad, "u").is_err(), "{bad}");
        }
        let message = url("http://example.com/s3cret", "u")
            .unwrap_err()
            .to_string();
        assert!(!message.contains("s3cret"), "{message}");
    }

    #[test]
    fn fields() {
        assert!(phone("380671234567").is_ok());
        assert!(phone("0671234567").is_ok());
        for bad in ["+380671234567", "38067123456", "067 123 456", ""] {
            assert!(phone(bad).is_err(), "{bad}");
        }
        assert!(email("etc@example.com").is_ok());
        for bad in [
            "etc",
            "@example.com",
            "etc@example",
            "e tc@example.com",
            "a@b@c.d",
        ] {
            assert!(email(bad).is_err(), "{bad}");
        }
        assert!(text("Ворона", "name", 6, true).is_ok());
        assert!(text("Ворона!", "name", 6, true).is_err());
        assert!(text(" ", "name", 6, true).is_err());
        assert!(text("", "name", 6, false).is_ok());
        assert!(logo(b"\x89PNG\r\n\x1a\nrest", 100).is_ok());
        assert!(logo(b"\xff\xd8\xff\xe0", 100).is_ok());
        assert!(logo(b"GIF89a", 100).is_err());
        assert!(logo(&[0xff, 0xd8, 0xff, 0, 0], 4).is_err());
    }
}

//! Checks of what the bank would refuse, before anything is sent.

use alloc::borrow::Cow;

use monobank_core::{Error, InvalidRequest, Result};
#[cfg(any(feature = "tokio", feature = "blocking"))]
use monobank_core::{ensure_explicit_host, ensure_secure_url};

use crate::prelude::*;

pub(crate) fn invalid(message: impl Into<Cow<'static, str>>) -> Error {
    InvalidRequest::new(message).into()
}

/// A URL the bank sends something to, or sends the client to: absolute, with a host,
/// without a user name, password or fragment, `https` (plain `http` only to this
/// machine, for local tests). A query is allowed. Messages never quote the URL, which
/// often holds a secret.
///
/// With a front-end (`tokio` or `blocking`) the URL goes through `url`'s parser, as the
/// transports read URLs. Without one (a device), [`url_text`] checks the same rules
/// on the text, a little more strictly; the bank checks the rest.
#[cfg(any(feature = "tokio", feature = "blocking"))]
pub(crate) fn url(url: &str, what: &'static str) -> Result<()> {
    // Before parsing, which would make a host of the path in `https:/path`.
    ensure_explicit_host(url, what)?;
    let parsed =
        url::Url::parse(url).map_err(|_| invalid(format!("{what} is not a valid absolute URL")))?;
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

/// [`url`] without a front-end: [`url_text`].
#[cfg(not(any(feature = "tokio", feature = "blocking")))]
pub(crate) fn url(url: &str, what: &'static str) -> Result<()> {
    url_text(url, what)
}

/// The rules of [`url`] checked on the text, without a URL parser (`url` does not
/// build for every chip). Stricter where the parser would repair the text: spaces and
/// control characters anywhere are refused, not trimmed. The host is letters, digits, `-` and `.` in labels that are not empty and
/// do not start or end with `-`, four decimal numbers of 255 or less, or an IPv6
/// literal in brackets; an internationalized host (a label starting `xn--`) is refused,
/// as its punycode cannot be checked here.
#[cfg_attr(any(feature = "tokio", feature = "blocking"), allow(dead_code))]
pub(crate) fn url_text(url: &str, what: &'static str) -> Result<()> {
    let not_a_url = || invalid(format!("{what} is not a valid absolute URL"));
    let not_https = || invalid(format!("{what} must be https, with a host"));
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(not_a_url());
    }
    let (scheme, rest) = url.split_once("://").ok_or_else(not_a_url)?;
    let plain = if scheme.eq_ignore_ascii_case("https") {
        false
    } else if scheme.eq_ignore_ascii_case("http") {
        true
    } else {
        return Err(not_https());
    };
    if url.contains('#') {
        return Err(invalid(format!("{what} must not have a fragment")));
    }
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = rest.get(..end).unwrap_or_default();
    if authority.contains('@') {
        return Err(invalid(format!(
            "{what} must not contain a user name or password"
        )));
    }
    let (host, literal) = host_of(authority).ok_or_else(not_a_url)?;
    if host.is_empty() {
        return Err(not_https());
    }
    if !host_is_valid(host, literal) {
        return Err(not_a_url());
    }
    if plain && !is_loopback(host) {
        // As `ensure_secure_url` says it: the origin, never the path.
        return Err(Error::InsecureUrl(format!(
            "http://{}",
            authority.to_ascii_lowercase()
        )));
    }
    Ok(())
}

/// The host of `host[:port]` or `[v6][:port]`, and whether it was in brackets; `None`
/// when the port is not a number up to 65535 or the brackets do not close.
fn host_of(authority: &str) -> Option<(&str, bool)> {
    let (host, port, literal) = if let Some(v6) = authority.strip_prefix('[') {
        let (inside, after) = v6.split_once(']')?;
        let port = match after {
            "" => None,
            after => Some(after.strip_prefix(':')?),
        };
        (inside, port, true)
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port), false),
            None => (authority, None, false),
        }
    };
    // An empty port is allowed, as the URL standard allows it (`host:` is `host`).
    if let Some(port) = port
        && !port.is_empty()
        && !(port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok())
    {
        return None;
    }
    Some((host, literal))
}

/// Whether `host` is one the parser takes as it is written: an IPv6 address (in
/// brackets), four decimal numbers of 255 or less, or a name of ASCII letters, digits
/// and `-` in dot-separated labels. Narrower than the parser on purpose: it also
/// takes other characters, hexadecimal or octal IPv4 forms and punycode, which this
/// check cannot verify.
fn host_is_valid(host: &str, literal: bool) -> bool {
    if literal {
        return host.parse::<core::net::Ipv6Addr>().is_ok();
    }
    let labels: Vec<&str> = host.split('.').collect();
    // The parser reads a host whose last label is a number as an IPv4 address.
    let last_is_number = labels.last().is_some_and(|label| {
        !label.is_empty() && label.bytes().all(|b| b.is_ascii_digit())
            || label.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("0x"))
    });
    if last_is_number {
        return host.parse::<core::net::Ipv4Addr>().is_ok();
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
            && !label
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case("xn--"))
    })
}

/// This machine, as `ensure_secure_url` reads it: `localhost`, `127.0.0.0/8` written
/// as four decimal numbers, `::1` written so.
fn is_loopback(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") || host == "::1" {
        return true;
    }
    let mut parts = host.split('.');
    let first = parts.next();
    let rest: Vec<&str> = parts.collect();
    first == Some("127")
        && rest.len() == 3
        && rest.iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|b| b.is_ascii_digit())
                && part.parse::<u8>().is_ok()
        })
}

/// The path of a client's base URL, if it was given: none. The signature covers the
/// API's path (`/personal/...`). Behind a prefix the path sent is another one, and
/// whether the bank would see it with or without the prefix depends on the proxy, so a
/// prefix is refused rather than guessed.
#[cfg(any(feature = "tokio", feature = "blocking"))]
pub(crate) fn base_url_path(path: Option<&str>) -> Result<()> {
    if path.is_some_and(|path| !matches!(path, "" | "/")) {
        return Err(invalid(
            "the base URL of the providers API must have no path: requests are signed \
             over the API's own path",
        ));
    }
    Ok(())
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

    const TEXT_OK: [&str; 8] = [
        "https://example.com/cb?x=1",
        "HTTPS://Example.com:8443/p",
        "https://example.com",
        "https://example.com?x=1",
        "http://127.0.0.1:8080/cb",
        "http://127.255.0.9/cb",
        "http://localhost/cb",
        "http://[::1]:9000/x",
    ];

    const TEXT_BAD: [&str; 36] = [
        "http://example.com/cb",
        "https://user:pw@example.com/",
        "https://user@example.com/",
        "https://example.com/#f",
        "https://example.com#",
        "ftp://example.com/",
        "myapp://x",
        "/relative",
        "",
        "https://",
        "https:///path",
        "https://:443/",
        "https://exa mple.com/",
        " https://example.com/",
        "https://example.com/\n",
        "https:example.com",
        "https://example.com:80a/",
        "https://example.com:99999/",
        "http://127.0.0.1.example.com/",
        "http://128.0.0.1/",
        "http://[::2]/",
        // Hosts the parser refuses (found in review).
        "https://exa<mple.com/",
        "https://[zz]/",
        "https://[1:2:3]/",
        "https://exa%zzmple.com/",
        "https://%/",
        "https://xn--/",
        "https://ex|ample.com/",
        "https://ex^ample.com/",
        "https://255.255.255.256/",
        // Hosts the parser takes and the text check cannot verify: refused.
        "https://xn--bcher-kva.example/",
        "https://0x7f.1/",
        "https://01.2.3.4/",
        "https://ex_ample.com/",
        "https://a..b/",
        "https://-a.example/",
    ];

    /// Parts of URLs combined into every URL of the agreement test below: hosts the
    /// parser takes and refuses, ports, paths, schemes.
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    const HOSTS: [&str; 34] = [
        "example.com",
        "EXAMPLE.com",
        "a-b.example",
        "exa<mple.com",
        "[zz]",
        "[1:2:3]",
        "[::1]",
        "[2001:db8::1]",
        "[::ffff:1.2.3.4]",
        "[::1%25eth0]",
        "exa%zzmple.com",
        "%",
        "exa%41mple.com",
        "xn--",
        "xn--bcher-kva.example",
        "ex|ample.com",
        "ex^ample.com",
        "ex`ample.com",
        "ex{ample}.com",
        "ex\\ample.com",
        "ex\"ample.com",
        "exa!mple.com",
        "ex_ample.com",
        "255.255.255.255",
        "255.255.255.256",
        "1.2.3.4",
        "01.2.3.4",
        "0x7f.1",
        "123",
        "a.123",
        "a..b",
        "a.",
        "-a.com",
        "localhost",
    ];
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    const PORTS: [&str; 7] = ["", ":", ":443", ":65535", ":65536", ":-1", ":0x10"];
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    const TAILS: [&str; 4] = ["", "/", "/cb?x=1", "?x"];
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    const SCHEMES: [&str; 3] = ["https://", "http://", "HTTPS://"];

    #[test]
    fn a_url_without_two_slashes_is_refused_unquoted() {
        for text in [
            "http:/s3cret/x",
            "http:///s3cret/x",
            "http:s3cret/x",
            "https:/s3cret/v1",
            "https:///s3cret/v1",
            "https:s3cret/x",
            "https:\\s3cret\\x",
        ] {
            for error in [url(text, "u"), url_text(text, "u")].map(Result::unwrap_err) {
                assert!(
                    matches!(error, Error::InvalidRequest(_)),
                    "{text}: {error:?}"
                );
                assert!(!format!("{error} {error:?}").contains("s3cret"), "{text}");
            }
        }
        for ok in [
            "HTTPS://Example.com/cb",
            "https://example.com:8443/cb",
            "https://[2001:db8::1]/cb",
            "http://127.0.0.1/cb",
        ] {
            assert!(url(ok, "u").is_ok() && url_text(ok, "u").is_ok(), "{ok}");
        }
    }

    /// The text check, written from the rules of `url` (not from its output): the
    /// same answers on usual URLs, a refusal where the parser would repair the text.
    #[test]
    fn url_text_follows_the_rules() {
        for ok in TEXT_OK {
            assert!(url_text(ok, "u").is_ok(), "{ok}");
        }
        for bad in TEXT_BAD {
            assert!(url_text(bad, "u").is_err(), "{bad}");
        }
        // Plain http to another host is the same error as the parser's check gives.
        let error = url_text("http://example.com/s3cret", "u").unwrap_err();
        assert!(matches!(error, Error::InsecureUrl(_)), "{error:?}");
        assert!(!error.to_string().contains("s3cret"), "{error}");
        for bad in TEXT_BAD {
            if let Err(error) = url_text(bad, "u") {
                assert!(!format!("{error:?}").contains("pw@"), "{error:?}");
            }
        }
    }

    /// Stricter, never looser: what the text check takes, the parser takes too. Run
    /// over the lists above and over every URL made of `SCHEMES`, `HOSTS`, `PORTS` and
    /// `TAILS`; the parser must refuse some of each list for the test to mean anything.
    #[cfg(any(feature = "tokio", feature = "blocking"))]
    #[test]
    fn url_text_accepts_nothing_the_parser_refuses() {
        let mut urls: Vec<String> = TEXT_OK
            .iter()
            .chain(TEXT_BAD.iter())
            .map(|u| (*u).to_owned())
            .collect();
        for scheme in SCHEMES {
            for host in HOSTS {
                for port in PORTS {
                    for tail in TAILS {
                        urls.push(format!("{scheme}{host}{port}{tail}"));
                    }
                }
            }
        }
        let (mut text_ok, mut parser_refused) = (0, 0);
        for text in &urls {
            let parser = url(text, "u");
            if url_text(text, "u").is_ok() {
                text_ok += 1;
                assert!(parser.is_ok(), "{text}");
            }
            if matches!(parser, Err(Error::InvalidRequest(_))) {
                parser_refused += 1;
            }
        }
        assert!(
            text_ok > 100 && parser_refused > 100,
            "{text_ok} {parser_refused}"
        );
        // The review's cases are ones the parser refuses.
        for bad in TEXT_BAD.iter().skip(21).take(9) {
            assert!(url(bad, "u").is_err(), "{bad}");
        }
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

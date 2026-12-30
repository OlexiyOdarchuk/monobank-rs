//! Checks of what the bank would refuse, before anything is sent.

use alloc::borrow::Cow;

#[cfg(feature = "std")]
use monobank_core::ensure_url_as_written;
use monobank_core::is_hidden_char;
use monobank_core::{Error, InvalidRequest, Result, ensure_explicit_host};

use crate::prelude::*;

pub(crate) fn invalid(message: impl Into<Cow<'static, str>>) -> Error {
    InvalidRequest::new(message).into()
}

/// A URL the bank sends something to, or sends the client to: absolute, with a host,
/// without a user name, password or fragment, `https` (plain `http` only to this
/// machine, for local tests). A query is allowed. It is sent as written, so what the
/// parser would correct or drop is refused ([`ensure_url_as_written`]). Messages never
/// quote the URL, which often holds a secret.
///
/// With `std` the URL goes through `url`'s parser, as the transports read URLs.
/// Without it (a device; `url` does not build for every chip), [`url_text`] checks the
/// same rules on the text, more strictly; the bank checks the rest.
#[cfg(feature = "std")]
pub(crate) fn url(url: &str, what: &'static str) -> Result<()> {
    // Before parsing, which would make a host of the path in `https:/path`.
    ensure_url_as_written(url, what)?;
    let parsed =
        url::Url::parse(url).map_err(|_| invalid(format!("{what} is not a valid absolute URL")))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(invalid(format!("{what} must be https, with a host")));
    }
    // As the transports' `ensure_secure_url`, which needs a front-end: plain `http`
    // only to this machine.
    let loopback = match parsed.host() {
        Some(url::Host::Domain(domain)) => domain == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if parsed.scheme() == "http" && !loopback {
        return Err(Error::InsecureUrl(parsed.origin().ascii_serialization()));
    }
    Ok(())
}

/// [`url`] without `std`: [`url_text`].
#[cfg(not(feature = "std"))]
pub(crate) fn url(url: &str, what: &'static str) -> Result<()> {
    url_text(url, what)
}

/// Schemes a redirect may not use: a browser runs them or reads them itself.
const BROWSER_SCHEMES: [&str; 13] = [
    "http",
    "javascript",
    "data",
    "file",
    "blob",
    "vbscript",
    "about",
    "filesystem",
    "view-source",
    "jar",
    "feed",
    "content",
    "intent",
];

/// `redirectUrl`, where the client's browser goes: `https` with the rules of [`url`],
/// or an application's own scheme (`myapp://done`), of which only the text is checked:
/// a scheme as RFC 3986 writes it that is not one of [`BROWSER_SCHEMES`], nor is what
/// follows it (`myapp:javascript:`). No spaces, control or invisible characters or
/// backslashes, in any scheme. Messages never quote the URL.
pub(crate) fn redirect_url(redirect: &str, what: &'static str) -> Result<()> {
    if redirect
        .chars()
        .any(|c| c.is_whitespace() || is_hidden_char(c))
        || redirect.contains('\\')
    {
        return Err(invalid(format!(
            "{what} must not have spaces, line breaks, control or invisible characters or \
             backslashes"
        )));
    }
    let (scheme, rest) = split_scheme(redirect)
        .ok_or_else(|| invalid(format!("{what} is not a valid absolute URL")))?;
    if scheme.eq_ignore_ascii_case("https") {
        return url(redirect, what);
    }
    let nested = core::iter::successors(split_scheme(rest), |(_, rest)| split_scheme(rest));
    if core::iter::once(scheme)
        .chain(nested.map(|(scheme, _)| scheme))
        .any(|scheme| {
            BROWSER_SCHEMES
                .iter()
                .any(|refused| scheme.eq_ignore_ascii_case(refused))
        })
    {
        return Err(invalid(format!(
            "{what} must be https or an application's own scheme"
        )));
    }
    Ok(())
}

/// `scheme:rest`, the scheme as RFC 3986 writes it.
fn split_scheme(text: &str) -> Option<(&str, &str)> {
    text.split_once(':').filter(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// The rules of [`url`] checked on the text, without a URL parser (`url` does not
/// build for every chip). The host is letters, digits,
/// `-` and `.` in labels that are not empty and do not start or end with `-`, four decimal numbers of 255 or less, or an IPv6
/// literal in brackets; an internationalized host (a label starting `xn--`) is refused,
/// as its punycode cannot be checked here.
#[cfg_attr(feature = "std", allow(dead_code))]
pub(crate) fn url_text(url: &str, what: &'static str) -> Result<()> {
    let not_a_url = || invalid(format!("{what} is not a valid absolute URL"));
    let not_https = || invalid(format!("{what} must be https, with a host"));
    as_written(url, what)?;
    let (scheme, rest) = url.split_once("://").ok_or_else(not_a_url)?;
    let plain = if scheme.eq_ignore_ascii_case("https") {
        false
    } else if scheme.eq_ignore_ascii_case("http") {
        true
    } else {
        return Err(not_https());
    };
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = rest.get(..end).unwrap_or_default();
    let (host, literal) = host_of(authority).ok_or_else(not_a_url)?;
    if host.is_empty() {
        return Err(not_https());
    }
    if !host_is_valid(host, literal) {
        let punycode = !literal
            && host.split('.').any(|label| {
                label
                    .get(..4)
                    .is_some_and(|p| p.eq_ignore_ascii_case("xn--"))
            });
        if punycode {
            return Err(invalid(format!(
                "{what} has an internationalized (punycode) host, which cannot be checked \
                 without the std feature"
            )));
        }
        // Characters a host may have that this check does not verify: the URL may well
        // be valid, so say what is refused rather than call it invalid.
        if !literal
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
        {
            return Err(invalid(format!(
                "{what} has a host this check cannot verify without the std feature (only \
                 ASCII letters, digits and - in labels, or four decimal numbers)"
            )));
        }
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

/// Core's `ensure_url_as_written` for this check, which cannot use it: it needs `std`.
/// The rules for the host are [`host_is_valid`]'s, which takes less.
#[cfg_attr(feature = "std", allow(dead_code))]
fn as_written(url: &str, what: &'static str) -> Result<()> {
    ensure_explicit_host(url, what)?;
    let refuse = |rule: &str| Err(invalid(format!("{what} must not have {rule}")));
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return refuse("spaces, line breaks or other control characters");
    }
    if url.contains('\\') {
        return refuse("backslashes");
    }
    if url.contains('#') {
        return refuse("a fragment (`#`)");
    }
    let rest = url.split_once("//").map_or("", |(_, rest)| rest);
    let (authority, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    if authority.contains('@') {
        return refuse("a user name or password");
    }
    let escapes_end_well = url.split('%').skip(1).all(|after| {
        matches!(after.as_bytes(), [a, b, ..] if a.is_ascii_hexdigit() && b.is_ascii_hexdigit())
    });
    if !escapes_end_well {
        return refuse("a `%` without two hex digits after it");
    }
    let path = path.split('?').next().unwrap_or_default();
    let dots = |segment: &str| {
        matches!(
            segment.to_ascii_lowercase().as_str(),
            "." | ".." | "%2e" | ".%2e" | "%2e." | "%2e%2e"
        )
    };
    if path.split('/').any(dots) {
        return refuse("`.` or `..` in the path");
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

    const TEXT_BAD: [&str; 37] = [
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
        "https://xn--a.example/",
    ];

    /// Parts of URLs combined into every URL of the agreement test below: hosts the
    /// parser takes and refuses, ports, paths, schemes.
    #[cfg(feature = "std")]
    const HOSTS: [&str; 35] = [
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
        "xn--a.example",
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
    #[cfg(feature = "std")]
    const PORTS: [&str; 7] = ["", ":", ":443", ":65535", ":65536", ":-1", ":0x10"];
    #[cfg(feature = "std")]
    const TAILS: [&str; 4] = ["", "/", "/cb?x=1", "?x"];
    #[cfg(feature = "std")]
    const SCHEMES: [&str; 3] = ["https://", "http://", "HTTPS://"];

    /// `redirectUrl` takes an application's own scheme; what a browser runs or reads
    /// itself is refused, and `https` keeps the rules of the other URLs.
    #[test]
    fn a_redirect_may_use_an_applications_scheme() {
        for ok in [
            "https://example.com/signed",
            "HTTPS://example.com/signed?x=1",
            "myapp://auth/done",
            "com.example.app:/done",
            "com.example.app:done",
            "my-app+v2://done?state=1#part",
            "MyApp://",
            "myapp://javascript:x",
            "myapp://open?next=data:x",
        ] {
            assert!(redirect_url(ok, "u").is_ok(), "{ok}");
        }
        for bad in [
            "http://example.com/s3cret",
            "http://127.0.0.1/s3cret",
            "HtTp://localhost/s3cret",
            "javascript:s3cret()",
            "JavaScript://s3cret",
            "data:text/html,s3cret",
            "DATA:,s3cret",
            "file:///s3cret",
            "File:/s3cret",
            "blob:https://example.com/s3cret",
            "vbscript:s3cret",
            "VBScript:s3cret",
            "about:s3cret",
            "filesystem:https://example.com/s3cret",
            "view-source:https://example.com/s3cret",
            "jar:file:///s3cret",
            "feed:https://example.com/s3cret",
            "content://s3cret",
            "Intent://s3cret#Intent;end",
            // A refused scheme inside an application's own.
            "myapp:javascript:s3cret",
            "myapp:other:DATA:,s3cret",
            // Invisible and control characters, anywhere.
            "myapp://s3cret\u{200b}",
            "myapp\u{200d}://s3cret",
            "\u{feff}myapp://s3cret",
            "myapp://s3\u{ad}cret",
            "myapp://s3cret\u{202e}",
            "https://example.com/s3cret\u{2066}",
            "https://exa\u{200b}mple.com/s3cret",
            "myapp://s3cret\u{7f}",
            // `https` as the other URLs.
            "https:example.com/s3cret",
            "https:///s3cret",
            "https://user@example.com/s3cret",
            "https://example.com/s3cret#part",
            // In every scheme.
            "myapp://auth/s3 cret",
            " myapp://s3cret",
            "myapp://s3cret\n",
            "myapp://s3\tcret",
            "myapp://s3cret\u{0}",
            "myapp://s3cret\u{a0}",
            "myapp:\\s3cret",
            "myapp://auth\\s3cret",
            " javascript:s3cret",
            "java\nscript:s3cret",
            // No scheme.
            "",
            "s3cret",
            "/s3cret",
            "//example.com/s3cret",
            "://s3cret",
            "1app://s3cret",
            "my_app://s3cret",
            "my%61pp://s3cret",
            "прог://s3cret",
        ] {
            let error = redirect_url(bad, "the redirect URL").expect_err(bad);
            assert!(
                matches!(error, Error::InvalidRequest(_)),
                "{bad:?}: {error:?}"
            );
            let text = format!("{error} {error:?}");
            assert!(!text.contains("s3"), "{bad:?}: {text}");
        }
    }

    /// What the parser would correct or drop is refused: the bank gets the text, not
    /// what was parsed from it. Both checks, with a parser and without one.
    #[test]
    fn a_url_the_parser_would_change_is_refused() {
        for bad in [
            "https:example.com/s3cret",
            "https:///example.com/s3cret",
            "https:\\\\example.com\\s3cret",
            "https://example.com\\s3cret",
            "https://example.com/a\\s3cret",
            " https://example.com/s3cret",
            "https://example.com/s3cret ",
            "https://example.com/s3 cret",
            "https://example.com/s3\tcret",
            "https://example.com/s3\ncret",
            "https://example.com/s3cret\r\n",
            "https://@example.com/s3cret",
            "https://example.com/s3cret%zz",
            "https://example.com/s3cret#",
            "https://example.com/s3cret?q=a\\b",
            "https://example.com/a/../s3cret",
            "https://example.com/./s3cret",
            "https://example.com/s3cret/..",
            "https://example.com/%2e%2E/s3cret",
            "https://example.com/.%2e/s3cret",
            "https://example.com/s3cret%2",
        ] {
            for result in [url(bad, "u"), url_text(bad, "u")] {
                let error = result.expect_err(bad);
                assert!(matches!(error, Error::InvalidRequest(_)), "{bad:?}");
                assert!(
                    !format!("{error} {error:?}").contains("s3"),
                    "{bad:?}: {error}"
                );
            }
        }
    }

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
    #[cfg(feature = "std")]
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

    /// With `std`, whatever else is on, the parser decides: hosts the text check cannot
    /// verify are taken, and the text check says why it refuses them.
    #[cfg(feature = "std")]
    #[test]
    fn with_std_the_parser_decides() {
        for host in ["xn--e1afmkfd.xn--j1amh", "my_app.example.com"] {
            let text = format!("https://{host}/cb");
            assert!(url(&text, "u").is_ok(), "{text}");
            let refused = url_text(&text, "u").unwrap_err().to_string();
            assert!(!refused.contains("not a valid"), "{refused}");
        }
        assert!(
            url_text("https://xn--e1afmkfd.xn--j1amh/cb", "u")
                .unwrap_err()
                .to_string()
                .contains("punycode")
        );
    }

    #[cfg(feature = "std")]
    proptest::proptest! {
        /// Never looser than the parser, over URLs made of characters hosts and ports
        /// are made of, the odd ones included.
        #[test]
        fn url_text_is_never_looser_than_the_parser(
            text in "(https?|HTTPS|ftp)://[a-zA-Z0-9._~%!@:\\[\\]-]{0,24}(:[0-9a-x]{0,6})?(/[a-z?=#]{0,5})?",
        ) {
            if url_text(&text, "u").is_ok() {
                proptest::prop_assert!(url(&text, "u").is_ok(), "{}", text);
            }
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

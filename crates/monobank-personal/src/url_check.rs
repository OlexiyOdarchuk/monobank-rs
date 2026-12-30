//! The check of a webhook or callback URL before it is sent (`set_webhook`,
//! `create_payment`): the rule of base URLs, but with a query allowed, as the bank takes
//! one. A webhook URL's path holds its secret (the docs advise the path, not the query),
//! so messages never quote the URL.
//!
//! With `std` the URL is parsed by the `url` crate (WHATWG). Without it there is no URL
//! parser here (`url` needs atomic read-modify-write, which riscv32imc lacks), so a
//! stricter check of the text stands in: it accepts only URLs the parsed check accepts
//! too (a test holds the two to that), and refuses some that check would accept (an
//! upper-case or non-ASCII host, `http://127.1`, a backslash, spaces around the URL).

use monobank_core::{Error, InvalidRequest, Result};

#[cfg(any(not(feature = "std"), test))]
use crate::prelude::*;

/// Refuses a URL that is not an absolute `https` URL with a host, has a user name or
/// password or a fragment, or is plain `http` to another machine.
pub(crate) fn check_webhook_url(url: &str) -> Result<()> {
    #[cfg(feature = "std")]
    return check_parsed(url);
    #[cfg(not(feature = "std"))]
    return check_text(url);
}

fn invalid(message: &'static str) -> Error {
    Error::InvalidRequest(InvalidRequest::new(message))
}

const NOT_ABSOLUTE: &str = "the webhook URL is not a valid absolute URL";
const NOT_HTTPS: &str = "the webhook URL must be https, with a host";
const USER_INFO: &str = "the webhook URL must not contain a user name or password";
const FRAGMENT: &str = "the webhook URL must not have a fragment";

#[cfg(feature = "std")]
fn check_parsed(url: &str) -> Result<()> {
    use url::{Host, Url};

    // Before parsing, which would make a host of the path in `https:/path`.
    monobank_core::ensure_explicit_host(url, "the webhook URL")?;
    let parsed = Url::parse(url).map_err(|_| invalid(NOT_ABSOLUTE))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(invalid(NOT_HTTPS));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid(USER_INFO));
    }
    if parsed.fragment().is_some() {
        return Err(invalid(FRAGMENT));
    }
    // The rule of core's `ensure_secure_url`, which only a front-end builds.
    let loopback = match parsed.host() {
        // The URL parser lowercases domains.
        Some(Host::Domain(domain)) => domain == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if parsed.scheme() == "http" && !loopback {
        return Err(Error::InsecureUrl(parsed.origin().ascii_serialization()));
    }
    Ok(())
}

/// The check without a URL parser: `scheme://host[:port][/path][?query]`, read as text.
#[cfg(any(not(feature = "std"), test))]
fn check_text(url: &str) -> Result<()> {
    // Spaces, controls and backslashes: the parser trims, drops or rewrites them; here
    // they are refused rather than guessed at.
    if url.bytes().any(|b| b <= b' ' || b == 0x7f || b == b'\\') {
        return Err(invalid(NOT_ABSOLUTE));
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(invalid(NOT_ABSOLUTE));
    };
    let https = if scheme.eq_ignore_ascii_case("https") {
        true
    } else if scheme.eq_ignore_ascii_case("http") {
        false
    } else if !scheme.is_empty()
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return Err(invalid(NOT_HTTPS));
    } else {
        return Err(invalid(NOT_ABSOLUTE));
    };
    if url.contains('#') {
        return Err(invalid(FRAGMENT));
    }
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = rest.get(..end).unwrap_or_default();
    if authority.contains('@') {
        return Err(invalid(USER_INFO));
    }
    let (host, port) = split_port(authority).ok_or_else(|| invalid(NOT_ABSOLUTE))?;
    let host = Host::read(host).ok_or_else(|| invalid(NOT_ABSOLUTE))?;
    let loopback = host.is_loopback();
    if !https && !loopback {
        let origin = match port {
            Some(port) if port != 80 => format!("http://{host}:{port}"),
            _ => format!("http://{host}"),
        };
        return Err(Error::InsecureUrl(origin));
    }
    Ok(())
}

/// A host as the parser would read it, or `None` where this check does not follow it.
#[cfg(any(not(feature = "std"), test))]
enum Host<'a> {
    Domain(&'a str),
    V4(core::net::Ipv4Addr),
    V6(core::net::Ipv6Addr),
}

#[cfg(any(not(feature = "std"), test))]
impl<'a> Host<'a> {
    fn read(host: &'a str) -> Option<Self> {
        if let Some(inner) = host.strip_prefix('[') {
            // Hex groups only: an embedded IPv4 part (`::ffff:1.2.3.4`) is left to the
            // parser.
            let address = inner.strip_suffix(']')?;
            if !address.bytes().all(|b| b.is_ascii_hexdigit() || b == b':') {
                return None;
            }
            return address.parse().ok().map(Self::V6);
        }
        // Lower-case ASCII only, no empty label: the parser lowercases, maps the rest
        // (IDNA) and checks punycode (`xn--`), which this check does not do. Write the
        // host in lower case; an internationalized one needs `std`.
        let labels_ok = host.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with("xn--")
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
        if !labels_ok {
            return None;
        }
        // A host whose last label is a number is an IPv4 address to the parser, which
        // also reads short and hex forms (`127.1`, `0x7f.1`): only the four-part
        // dotted decimal form is taken here.
        let last = host.rsplit('.').next().unwrap_or_default();
        let number = last.bytes().all(|b| b.is_ascii_digit())
            || last
                .strip_prefix("0x")
                .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()));
        if number {
            return host.parse().ok().map(Self::V4);
        }
        Some(Self::Domain(host))
    }

    fn is_loopback(&self) -> bool {
        match self {
            Self::Domain(domain) => *domain == "localhost",
            Self::V4(ip) => ip.is_loopback(),
            Self::V6(ip) => ip.is_loopback(),
        }
    }
}

/// The host as the parser writes it in an origin: an IPv6 address in the WHATWG form
/// (the first longest run of two or more zero groups as `::`, lower-case hex, no
/// embedded IPv4), which `Ipv6Addr`'s `Display` does not always give.
#[cfg(any(not(feature = "std"), test))]
impl core::fmt::Display for Host<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let ip = match self {
            Self::Domain(domain) => return f.write_str(domain),
            Self::V4(ip) => return write!(f, "{ip}"),
            Self::V6(ip) => ip.segments(),
        };
        // The first longest run of zero groups, if longer than one.
        let (mut best, mut run) = ((0, 0), (0, 0));
        for (at, group) in ip.iter().enumerate() {
            if *group == 0 {
                run = if run.1 == 0 {
                    (at, 1)
                } else {
                    (run.0, run.1 + 1)
                };
                if run.1 > best.1 {
                    best = run;
                }
            } else {
                run = (0, 0);
            }
        }
        f.write_str("[")?;
        let mut at = 0;
        while at < ip.len() {
            if best.1 > 1 && at == best.0 {
                f.write_str(if at == 0 { "::" } else { ":" })?;
                at += best.1;
                continue;
            }
            write!(f, "{:x}", ip.get(at).copied().unwrap_or_default())?;
            at += 1;
            if at < ip.len() {
                f.write_str(":")?;
            }
        }
        f.write_str("]")
    }
}

/// `host` and the port of `host[:port]`; `None` for a port that is not a number up to
/// 65535. An empty port (`host:`) is no port, as for the parser.
#[cfg(any(not(feature = "std"), test))]
fn split_port(authority: &str) -> Option<(&str, Option<u16>)> {
    let split = match authority.rfind(':') {
        // A colon inside `[...]` is part of an IPv6 address.
        Some(at) if !authority.get(at..)?.contains(']') => Some(at),
        _ => None,
    };
    let Some(at) = split else {
        return Some((authority, None));
    };
    let host = authority.get(..at)?;
    let port = authority.get(at + 1..)?;
    if port.is_empty() {
        return Some((host, None));
    }
    if !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Leading zeros are allowed by the parser (`:0443` is 443).
    let port = port.trim_start_matches('0');
    let port = if port.is_empty() {
        0
    } else {
        port.parse().ok()?
    };
    Some((host, Some(port)))
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn kind(result: &Result<()>) -> &'static str {
        match result {
            Ok(()) => "ok",
            Err(Error::InsecureUrl(_)) => "insecure",
            Err(Error::InvalidRequest(_)) => "invalid",
            Err(_) => "other",
        }
    }

    /// URLs both checks accept: what a webhook URL looks like.
    const ACCEPTED: &[&str] = &[
        "https://example.com/webhooks/monobank/personal/kV2x9Qm4Tz7Lp0Rs8Wn3",
        "https://example.com",
        "https://example.com/",
        "https://example.com:8443/hook?k=v&x=1",
        "https://example.com?k=v",
        "https://sub.domain-1.example.com/a/b/c",
        "https://203.0.113.7/hook",
        "https://[2001:db8::1]:8443/hook",
        "HTTPS://example.com/hook",
        "http://localhost:8080/hook",
        "http://127.0.0.1/hook",
        "http://127.10.0.1:3000/hook",
        "http://[::1]:8080/hook",
        "https://example.com/p%20ath",
        "https://example.com/шлях/секрет",
        "https://example.com:/hook",
    ];

    #[test]
    fn typical_urls_are_accepted_by_both() {
        for url in ACCEPTED {
            assert!(check_text(url).is_ok(), "text: {url}");
            assert!(check_parsed(url).is_ok(), "parsed: {url}");
        }
    }

    /// Each refused by both, with the same kind of error.
    const REFUSED: &[(&str, &str)] = &[
        ("", "invalid"),
        ("example.com/hook", "invalid"),
        ("/hook", "invalid"),
        ("ftp://example.com/hook", "invalid"),
        ("mailto://example.com", "invalid"),
        ("http:/s3cret/x", "invalid"),
        ("http:///s3cret/x", "invalid"),
        ("http:s3cret/x", "invalid"),
        ("https:/s3cret/v1", "invalid"),
        ("https:///s3cret/v1", "invalid"),
        ("https:s3cret/x", "invalid"),
        ("https:\\s3cret\\x", "invalid"),
        ("https:\\\\example.com\\hook", "invalid"),
        ("https://user:pw@example.com/hook", "invalid"),
        ("https://user@example.com/hook", "invalid"),
        ("https://example.com/hook#top", "invalid"),
        ("https://example.com:99999/hook", "invalid"),
        ("https://example.com:80a/hook", "invalid"),
        ("https://example.com.123/hook", "invalid"),
        ("https://[:::]/hook", "invalid"),
        ("http://example.com/hook", "insecure"),
        ("http://203.0.113.7:8080/hook", "insecure"),
        ("http://[2001:db8::1]/hook", "insecure"),
    ];

    #[test]
    fn bad_urls_are_refused_by_both_alike() {
        for (url, expected) in REFUSED {
            assert_eq!(kind(&check_text(url)), *expected, "text: {url}");
            assert_eq!(kind(&check_parsed(url)), *expected, "parsed: {url}");
        }
    }

    #[test]
    fn the_insecure_origin_is_the_parsers() {
        for url in [
            "http://example.com/hook?secret=1",
            "http://example.com:80/hook",
            "http://example.com:8080/s3cret",
            "http://203.0.113.7:8080/hook",
            "http://[2001:db8:0:0:1:0:0:1]/hook",
            "http://[0:0:0:0:0:0:0:2]/hook",
            "http://[1:0:0:0:0:0:0:0]/hook",
            "http://[0:0:1:0:0:0:0:0]:8080/hook",
            "http://[2001:DB8::ffff:0:1]/hook",
        ] {
            let (Err(Error::InsecureUrl(text)), Err(Error::InsecureUrl(parsed))) =
                (check_text(url), check_parsed(url))
            else {
                panic!("{url}");
            };
            assert_eq!(text, parsed, "{url}");
            assert!(!text.contains("hook") && !text.contains("s3cret"));
        }
    }

    /// What the text check refuses although the parser would accept it: stricter, never
    /// looser.
    #[test]
    fn the_text_check_is_stricter_where_it_cannot_parse() {
        for url in [
            " https://example.com/hook",
            "https://example.com/hook ",
            "https://example.com/ho\tok",
            "https://Example.com/hook",
            "https://приклад.укр/hook",
            // Valid punycode, but the text check cannot tell it from invalid.
            "https://xn--80ak6aa92e.com/hook",
            "http://127.1/hook",
            "http://LOCALHOST/hook",
            "https://example..com/hook",
        ] {
            assert!(check_text(url).is_err(), "text: {url}");
            assert!(check_parsed(url).is_ok(), "parsed: {url}");
        }
    }

    /// The characters of URLs, with the ones the rules turn on weighted up.
    fn url_like() -> impl Strategy<Value = String> {
        let piece = prop_oneof![
            Just("https://".to_owned()),
            Just("http://".to_owned()),
            Just("HTTP://".to_owned()),
            Just("localhost".to_owned()),
            Just("127.0.0.1".to_owned()),
            Just("[::1]".to_owned()),
            Just("[".to_owned()),
            Just("]".to_owned()),
            Just("example.com".to_owned()),
            Just(":".to_owned()),
            Just("@".to_owned()),
            Just("#".to_owned()),
            Just("/".to_owned()),
            Just("?".to_owned()),
            Just(".".to_owned()),
            Just("%".to_owned()),
            Just(" ".to_owned()),
            Just("\\".to_owned()),
            "[0-9]{1,6}",
            "[a-zA-Z0-9._~-]{1,8}",
            "\\PC{1,3}",
        ];
        proptest::collection::vec(piece, 0..12).prop_map(|parts| parts.concat())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4096))]

        /// Whatever the text check accepts, the parsed check accepts too; and when both
        /// refuse a URL as plain `http`, they name the same origin.
        #[test]
        fn the_text_check_never_accepts_more(url in url_like()) {
            let text = check_text(&url);
            let parsed = check_parsed(&url);
            if text.is_ok() {
                prop_assert!(parsed.is_ok(), "{url:?}: {parsed:?}");
            }
            if let (Err(Error::InsecureUrl(a)), Err(Error::InsecureUrl(b))) = (&text, &parsed) {
                prop_assert_eq!(a, b);
            }
        }
    }
}

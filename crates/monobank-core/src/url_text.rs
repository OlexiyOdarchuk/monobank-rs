//! The one check of a URL's text that has to come before parsing.

use alloc::format;
#[cfg(feature = "__url-check")]
use alloc::string::String;
use alloc::vec::Vec;
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::error::{Error, Result};
#[cfg(feature = "__url-check")]
use icu_normalizer::ComposingNormalizerBorrowed;
#[cfg(feature = "__url-check")]
use icu_properties::CodePointMapData;
#[cfg(feature = "__url-check")]
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};

/// Refuses a URL whose text does not have `//` and a host right after the scheme. Call
/// it before parsing: the parser repairs `https:/x`, `https:///x`, `https:x` and
/// `https:\x` into `https://x`, so a part of the path becomes the host, which is then
/// connected to and named in errors and logs.
///
/// Ordinary URLs pass whatever their scheme; the caller checks the scheme and the rest
/// after parsing. `what` names the URL in the message, which never quotes it.
///
/// # Errors
///
/// [`Error::InvalidRequest`].
#[doc(hidden)]
pub fn ensure_explicit_host(url: &str, what: &str) -> Result<()> {
    if has_explicit_host(url) {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{what} is not a valid absolute URL: `//` and a host must follow the scheme"
        )))
    }
}

/// The part of [`ensure_url_as_written`] that does not look at the letters of the host, so
/// it needs no Unicode tables and no `std`: a caller without them refuses every host but a
/// plain ASCII one itself.
///
/// # Errors
///
/// [`Error::InvalidRequest`], which never quotes the URL.
#[doc(hidden)]
pub fn ensure_url_text_as_written(url: &str, what: &str) -> Result<()> {
    ensure_explicit_host(url, what)?;
    let refuse = |rule: &str| Err(Error::invalid(format!("{what} must not have {rule}")));
    // The parser trims these at the ends, drops tabs and line breaks, and encodes a space.
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return refuse("spaces, line breaks or other control characters");
    }
    // Read as `/` by the parser.
    if url.contains('\\') {
        return refuse("backslashes");
    }
    // Never sent in a request.
    if url.contains('#') {
        return refuse("a fragment (`#`)");
    }
    // The authority ends at the first `/` or `?` after `//`. The text is looked at, not the
    // parsed URL: the parser drops an empty user name (`https://@host`).
    let authority = url
        .split_once("//")
        .map(|(_, rest)| rest.split(['/', '?']).next().unwrap_or(rest));
    if authority.is_some_and(|authority| authority.contains('@')) {
        return refuse("a user name or password");
    }
    // A `%` that starts no escape is left to whoever reads the URL next to guess.
    let escapes_end_well = url.split('%').skip(1).all(|after| {
        matches!(after.as_bytes(), [a, b, ..] if a.is_ascii_hexdigit() && b.is_ascii_hexdigit())
    });
    if !escapes_end_well {
        return refuse("a `%` without two hex digits after it");
    }
    let path = url.split_once("//").map_or("", |(_, rest)| rest);
    let path = path.split('?').next().unwrap_or_default();
    // The first piece is the host, which is never a dot segment.
    if path.split('/').skip(1).any(is_dot_segment) {
        return refuse("`.` or `..` in the path");
    }
    Ok(())
}

/// An `http` or `https` URL read from its text by [`web_url_of_text`].
#[doc(hidden)]
#[derive(Clone, Copy)]
pub struct WebUrl<'a> {
    /// Whether it is plain `http`.
    pub plain: bool,
    /// The host, an IPv6 address without its brackets.
    pub host: &'a str,
    /// The host and the port, as written.
    pub authority: &'a str,
}

/// Reads an absolute `http` or `https` URL without a URL parser (`url` does not build for
/// every chip), for the crates that check callback URLs without `std`: never looser than the
/// parser. [`ensure_url_text_as_written`], and the host is letters, digits, `-` and `.` in
/// labels that are not empty and do not start or end with `-`, four decimal numbers of 255 or
/// less, or an IPv6 literal in brackets; an internationalized host (a label starting `xn--`)
/// is refused, as its punycode cannot be checked here. The caller decides on plain `http`.
///
/// # Errors
///
/// [`Error::InvalidRequest`], which never quotes the URL.
#[doc(hidden)]
pub fn web_url_of_text<'a>(url: &'a str, what: &str) -> Result<WebUrl<'a>> {
    let not_a_url = || Error::invalid(format!("{what} is not a valid absolute URL"));
    let not_https = || Error::invalid(format!("{what} must be https, with a host"));
    ensure_url_text_as_written(url, what)?;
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
            return Err(Error::invalid(format!(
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
            return Err(Error::invalid(format!(
                "{what} has a host this check cannot verify without the std feature (only \
                 ASCII letters, digits and - in labels, or four decimal numbers)"
            )));
        }
        return Err(not_a_url());
    }
    Ok(WebUrl {
        plain,
        host,
        authority,
    })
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
        return host.parse::<Ipv6Addr>().is_ok();
    }
    let labels: Vec<&str> = host.split('.').collect();
    // The parser reads a host whose last label is a number as an IPv4 address.
    let last_is_number = labels.last().is_some_and(|label| {
        !label.is_empty() && label.bytes().all(|b| b.is_ascii_digit())
            || label.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("0x"))
    });
    if last_is_number {
        return host.parse::<Ipv4Addr>().is_ok();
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

/// The check of a URL the SDK sends on as written, such as a webhook address: the bank
/// gets the text and not what was parsed from it, so what is checked after parsing must
/// be what the text says. [`ensure_explicit_host`], and nothing that makes the parser
/// read another scheme, host or path:
///
/// - whitespace and control characters, backslashes, a fragment, a user name or
///   password, a `%` without two hex digits;
/// - in the host: invisible characters (Unicode's category `Cf`), the dots U+3002,
///   U+FF0E and U+FF61, the full-width forms U+FF01 to U+FF5E, `%`, and a number that is
///   not a dotted IPv4 address as usually written (`127.1`, `0x7f.1`, `2130706433`);
/// - in a non-ASCII host also: anything but letters, decimal digits, marks and the signs
///   U+00B7, U+3007 and U+30FB, variation selectors, U+034F, and whatever the parser's
///   mapping replaces or drops (mathematical and segmented digits, which it reads as an
///   IPv4 address, among them). The Thai and Lao vowels U+0E33 and U+0EB3 pass. A name
///   with a sign that is refused (the Hebrew gershayim, the Armenian ligature `և`, a
///   typographic apostrophe) is written in its `xn--` form; so is one with `ß`, which
///   passes, since old parsers read it as `ss`;
/// - in the path: the segments `.` and `..`, also written with `%2e`.
///
/// The parser may still change the letter case of the scheme and host, drop a default or
/// empty port and a dot after an IPv4 address, rewrite the text of an IPv6 address,
/// compose the letters of an international host name, and percent-encode
/// characters of the path and query.
///
/// # Errors
///
/// [`Error::InvalidRequest`], which never quotes the URL.
#[doc(hidden)]
#[cfg(feature = "__url-check")]
pub fn ensure_url_as_written(url: &str, what: &str) -> Result<()> {
    ensure_url_text_as_written(url, what)?;
    let refuse = |rule: &str| Err(Error::invalid(format!("{what} must not have {rule}")));
    // `ensure_explicit_host` saw `//`; the authority ends at `/` or `?`.
    let authority = url.split_once("//").map_or("", |(_, rest)| {
        rest.split(['/', '?']).next().unwrap_or(rest)
    });
    if authority
        .chars()
        .any(|c| is_format(c) || matches!(c, '\u{3002}' | '\u{ff01}'..='\u{ff5e}' | '\u{ff61}'))
    {
        return refuse("invisible or look-alike characters in the host");
    }
    if authority.contains('%') {
        return refuse("a `%` in the host");
    }
    if !host_labels_read_as_written(authority) {
        return refuse("characters in the host that are not letters, digits or marks as read");
    }
    if !is_the_host_as_read(authority) {
        return refuse("an IP address in a short or numeric form");
    }
    Ok(())
}

#[cfg(feature = "__url-check")]
/// `false` for a host that the parser reads as an IPv4 address and writes another way:
/// one that ends in a number, unless it is the dotted form. A dot at the end is allowed.
fn is_the_host_as_read(authority: &str) -> bool {
    // An IPv6 address stays the same address however it is written.
    if authority.starts_with('[') {
        return true;
    }
    let host = authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host);
    let host = host.strip_suffix('.').unwrap_or(host);
    let last = host.rsplit('.').next().unwrap_or(host);
    let hex = last.strip_prefix("0x").or_else(|| last.strip_prefix("0X"));
    let number = match hex {
        Some(digits) => digits.bytes().all(|b| b.is_ascii_hexdigit()),
        None => !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()),
    };
    !number || host.parse::<Ipv4Addr>().is_ok()
}

/// `false` for a host with a non-ASCII label that holds anything but letters, decimal
/// digits and marks (no variation selector, no U+034F), or that the parser's mapping
/// (UTS 46) turns into another text than the written one in small letters and composed
/// form: a circled or double-struck letter, an invisible filler.
#[cfg(feature = "__url-check")]
fn host_labels_read_as_written(authority: &str) -> bool {
    let categories = CodePointMapData::<GeneralCategory>::new();
    let letters_digits_marks = GeneralCategoryGroup::Letter
        .union(GeneralCategoryGroup::Mark)
        .union(GeneralCategoryGroup::DecimalNumber);
    let host = authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host);
    host.split('.')
        .filter(|label| !label.is_ascii())
        .all(|label| {
            let allowed = label.chars().all(|c| {
                (c.is_ascii()
                || letters_digits_marks.contains(categories.get(c))
                // Signs that real domains use.
                || matches!(c, '\u{b7}' | '\u{3007}' | '\u{30fb}'))
                    && !matches!(
                        c,
                        '\u{34f}' | '\u{180b}'..='\u{180d}' | '\u{180f}' | '\u{fe00}'..='\u{fe0f}'
                            | '\u{e0100}'..='\u{e01ef}'
                    )
            });
            // Letter by letter: a whole word would end a Greek name in the final sigma.
            let small: String = label.chars().flat_map(char::to_lowercase).collect();
            let composed = ComposingNormalizerBorrowed::new_nfc().normalize(&small);
            // The one vowel of Thai and of Lao that the mapping writes as two signs.
            let composed = composed
                .replace('\u{e33}', "\u{e4d}\u{e32}")
                .replace('\u{eb3}', "\u{ecd}\u{eb2}");
            allowed && idna::domain_to_unicode(label).0 == composed
        })
}

/// `.` or `..` as the parser reads them, which it removes from a path.
fn is_dot_segment(segment: &str) -> bool {
    let mut rest = segment;
    let mut dots = 0;
    while !rest.is_empty() {
        rest = match rest.get(..3) {
            Some(escape) if escape.eq_ignore_ascii_case("%2e") => rest.get(3..).unwrap_or_default(),
            _ => match rest.strip_prefix('.') {
                Some(rest) => rest,
                None => return false,
            },
        };
        dots += 1;
    }
    dots == 1 || dots == 2
}

#[cfg(feature = "__url-check")]
/// Whether `c` is in the general category `Cf` (format) of Unicode 16.0.
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{600}'..='\u{605}'
            | '\u{61c}'
            | '\u{6dd}'
            | '\u{70f}'
            | '\u{890}'..='\u{891}'
            | '\u{8e2}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}

/// Whether `host`, as a URL writes it (`[::1]` with or without the brackets), names this
/// machine: `localhost`, a name under it (RFC 6761), `127.0.0.0/8` written as four decimal
/// numbers, `::1`, and such an IPv4 address mapped into IPv6. A dot may end a name.
#[doc(hidden)]
#[must_use]
pub fn is_this_machine(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    match bare.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => return ip.is_loopback(),
        Ok(IpAddr::V6(ip)) => {
            return ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback());
        }
        Err(_) => {}
    }
    let name = bare.strip_suffix('.').unwrap_or(bare);
    let last = name.rsplit('.').next().unwrap_or_default();
    last.eq_ignore_ascii_case("localhost")
}

/// The scheme ends at the first `:`, as the parser reads it. The parser takes `\` for
/// `/` and drops tabs and line breaks, so none of them may stand where the host starts.
pub(crate) fn has_explicit_host(url: &str) -> bool {
    url.split_once(':')
        .filter(|(scheme, _)| !scheme.is_empty())
        .and_then(|(_, rest)| rest.strip_prefix("//"))
        .is_some_and(|rest| !rest.is_empty() && !rest.starts_with(['/', '\\', '\t', '\r', '\n']))
}

#[cfg(test)]
#[cfg(feature = "__url-check")]
mod tests {
    extern crate std;

    use std::string::String;
    use std::vec::Vec;

    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_host_must_follow_two_slashes() {
        for bad in [
            "http:/s3cret/x",
            "http:///s3cret/x",
            "http:s3cret/x",
            "https:/s3cret/v1",
            "https:///s3cret/v1",
            "https:s3cret/x",
            "https:\\s3cret\\x",
            "https:\\\\s3cret\\x",
            "https:/\\s3cret/x",
            "https://\\s3cret/x",
            // The parser drops tabs and line breaks, wherever they are.
            "https:/\t/s3cret/x",
            "https://\t/s3cret/x",
            "https://\r\n/s3cret/x",
            "blob:https://s3cret/x",
            "mailto:s3cret@e.example",
            "s3cret/x",
            "https://",
            "https:",
            "://s3cret/x",
            "",
        ] {
            let error = ensure_explicit_host(bad, "the base URL").unwrap_err();
            assert!(matches!(error, Error::InvalidRequest(_)), "{bad:?}");
            for text in [format!("{error}"), format!("{error:?}")] {
                assert!(text.contains("the base URL"), "{text}");
                assert!(!text.contains("s3cret"), "{bad:?}: {text}");
            }
        }
    }

    #[test]
    fn ordinary_urls_pass() {
        for ok in [
            "https://api.monobank.ua",
            "HTTPS://Api.Monobank.ua/",
            "https://h.example:8443/prefix?k=v",
            "https://[2001:db8::1]:8443/x",
            "http://[::1]:9000",
            "http://127.0.0.1",
            "http://localhost:8080/a//b",
            // The parser trims the space and reads the rest as written.
            " https://h.example/x",
            "https://h.example\\x",
        ] {
            assert!(ensure_explicit_host(ok, "u").is_ok(), "{ok}");
        }
    }

    #[test]
    fn a_url_sent_as_written_has_nothing_the_parser_would_change() {
        for bad in [
            "https://ivan@h.example/s3cret",
            "https://ivan:pw@h.example/s3cret",
            "https://@h.example/s3cret",
            "https://ivan@h.example?s3cret",
            "https://h.example/s3cret#part",
            "https://h.example/s3cret#",
            "https://h.example#s3cret",
            "https:h.example/s3cret",
            "https:\\\\h.example\\s3cret",
            "https://h.example\\s3cret",
            "https://h.example/a\\s3cret",
            "https://h.example/s3cret?a=\\",
            " https://h.example/s3cret",
            "https://h.example/s3cret ",
            "https://h.example/s3 cret",
            "https://h.exa mple/s3cret",
            "https://h.example/s3cret\n",
            "https://h.example/s3\rcret",
            "https://h.example/s3\tcret",
            "https://h.exa\nmple/s3cret",
            "https://h.example/s3cret\0",
            "\u{1}https://h.example/s3cret",
            "https://h.example/s3cret\u{a0}",
            "https://h.example/s3\u{2028}cret",
            "https://h.example/s3cret%zz",
            "https://h.example/s3cret%2",
            "https://h.example/s3cret%",
            "https://h.example/s3cret%g0",
            "https://h.example/s3cret%0g",
            "https://h.example/s3cret%%41",
            "https://h.example/s3cret?a=%&b=1",
            "https://h.example/%é0s3cret",
        ] {
            let error = ensure_url_as_written(bad, "the webhook URL").unwrap_err();
            assert!(matches!(error, Error::InvalidRequest(_)), "{bad:?}");
            for text in [format!("{error}"), format!("{error:?}")] {
                assert!(text.contains("the webhook URL"), "{text}");
                assert!(!text.contains("s3"), "{bad:?}: {text}");
            }
        }
        for ok in [
            "https://h.example",
            "HTTPS://Api.h.example:8443/a//b?x=1&y=%20%23",
            "https://[2001:db8::1]/t",
            "https://h.example/a@b?mail=c@d",
            "https://h.example/%5C",
            "https://h.example/%20%aF%Fa?x=%00",
            "https://приклад.укр/вебхук",
            "http://127.0.0.1:8080/x",
        ] {
            assert!(ensure_url_as_written(ok, "u").is_ok(), "{ok}");
        }
    }

    fn refused(url: &str) {
        let error = ensure_url_as_written(url, "the webhook URL").expect_err(url);
        for text in [format!("{error}"), format!("{error:?}")] {
            assert!(!text.contains("s3"), "{url:?}: {text}");
        }
    }

    fn allowed(url: &str) {
        assert!(ensure_url_as_written(url, "u").is_ok(), "{url:?}");
    }

    #[test]
    fn the_host_is_the_one_written() {
        for host in [
            "h.exa\u{ad}mple",
            "h.exa\u{200b}mple",
            "h.exa\u{2060}mple",
            "h.example\u{feff}",
            "приклад\u{200d}.укр",
            "h\u{3002}example",
            "h\u{ff0e}example",
            "h\u{ff61}example",
            "\u{ff48}.example",
            "h.example\u{ff1a}443",
            "h.ex%61mple",
            "h%2eexample",
            "127.1",
            "127.0.1",
            "0x7f.1",
            "0x7f.0.0.1",
            "0X7F000001",
            "2130706433",
            "017700000001",
            "127.000.000.001",
            "0x7f000001",
            // Neither a letter, a digit nor a mark, or one the mapping replaces or drops.
            "ⓗ.укр",
            "★.укр",
            "ℂ.example",
            // A Hebrew gershayim, an Armenian ligature, a typographic apostrophe.
            "צה\u{5f4}ל.example",
            "\u{587}.example",
            "l\u{2019}eau.example",
            "²\u{2460}.укр",
            "пр\u{fe0f}иклад.укр",
            "пр\u{34f}иклад.укр",
            "пр\u{115f}иклад.укр",
            // Digits that the mapping turns into an ordinary IPv4 address.
            "\u{1d7cf}\u{1d7d0}\u{1d7d5}.0.0.\u{1d7cf}",
            "\u{1fbf1}\u{1fbf2}\u{1fbf7}.0.0.\u{1fbf1}",
            "127.1.",
            "h.example.0x",
        ] {
            refused(&format!("https://{host}/s3cret"));
            refused(&format!("https://{host}:8443?s3cret"));
        }
        for host in [
            "127.0.0.1",
            "127.0.0.1.",
            "h.example.",
            "H.Example",
            "h.example:443",
            "h.example:",
            "1.example",
            "h.example1",
            "0x.example",
            "[::1]:8443",
            "[0:0:0:0:0:0:0:1]",
            "xn--80aikifvh.xn--j1amh",
            "приклад.укр",
            "ПРИКЛАД.УКР",
            "bücher.example",
            "उदाहरण.परीक्षा",
            "ตัวอย่าง.ไทย",
            "ΟΔΟΣ.ελ",
            "οδος.ελ",
            "faß.example",
            // Three signs real domains use.
            "コカ\u{30fb}コーラ.jp",
            "二\u{3007}二.jp",
            "col\u{b7}legi.cat",
            "xn--80aikifvh.укр",
            // The parser splits these two, common in Thai and Lao names.
            "น้ำ.ไทย",
            "ຄຳ.ລາວ",
            // Decomposed letters.
            "и\u{306}од.укр",
            "bu\u{308}cher.example",
        ] {
            allowed(&format!("https://{host}/t"));
        }
    }

    #[test]
    fn the_path_has_no_dot_segments() {
        for path in [
            "/.",
            "/..",
            "/a/./s3",
            "/a/../s3",
            "/%2e",
            "/%2E%2e/s3",
            "/a/.%2E",
            "/a/%2e./s3",
            "/a/..?x=1",
        ] {
            refused(&format!("https://h.example{path}"));
        }
        for path in [
            "/...",
            "/.well-known/x",
            "/a..b",
            "/%2e%2e%2e",
            "/%252e",
            "/a?b=/../c",
            // The parser only percent-encodes these.
            "/a\u{ad}b/\u{200b}",
            "/\u{3002}/\u{ff0e}\u{ff0e}",
        ] {
            allowed(&format!("https://h.example{path}"));
        }
    }

    /// The edges of every range of Unicode 16.0's category Cf, and their neighbours.
    #[test]
    fn the_format_characters() {
        for (first, last) in [
            (0xAD, 0xAD),
            (0x600, 0x605),
            (0x61C, 0x61C),
            (0x6DD, 0x6DD),
            (0x70F, 0x70F),
            (0x890, 0x891),
            (0x8E2, 0x8E2),
            (0x180E, 0x180E),
            (0x200B, 0x200F),
            (0x202A, 0x202E),
            (0x2060, 0x2064),
            (0x2066, 0x206F),
            (0xFEFF, 0xFEFF),
            (0xFFF9, 0xFFFB),
            (0x110BD, 0x110BD),
            (0x110CD, 0x110CD),
            (0x13430, 0x1343F),
            (0x1BCA0, 0x1BCA3),
            (0x1D173, 0x1D17A),
            (0xE0001, 0xE0001),
            (0xE0020, 0xE007F),
        ] {
            let is = |code| is_format(char::from_u32(code).unwrap());
            assert!(is(first) && is(last), "{first:x}");
            assert!(!is(first - 1) && !is(last + 1), "{first:x}");
        }
        let all = (0..=0x10_FFFF).filter_map(char::from_u32);
        assert_eq!(all.filter(|c| is_format(*c)).count(), 170);
    }

    /// The cases of the Go SDK's table (`internal/webhookurltest`, its #621) that the
    /// tests above lack, so both SDKs answer the same about one address.
    #[test]
    fn the_cases_shared_with_the_go_sdk() {
        for url in [
            "https://example.com\u{200e}:8443",
            "https://exam\u{e0061}ple.com",
            "https://exam\u{fe0f}ple.com",
            "https://exam\u{180b}ple.com",
            "https://exam\u{e0100}ple.com",
            "https://exam\u{34f}ple.com",
            "https://exam\u{3164}ple.com",
            "https://\u{2460}.example.com",
            "https://example\u{b2}.com",
            "https://example\u{2163}.com",
            "https://example\u{2024}com",
            "https://example.com\u{2044}a.example",
            "https://a\u{ff65}b.example",
            "https://a\u{2160}.example",
            "https://\u{1f4b3}.example.com",
            "https://exam\u{fffd}ple.com",
            "https://example.com\u{ff61}",
            "https://\u{ff11}.2.3.4",
            "https://a\u{ff01}.com",
            "https://a\u{ff5e}.com",
            "https://127.0.0.\u{1d7cf}",
            "https://a\u{1d7ce}.com",
            "https://a\u{1d7ff}.com",
            "https://127.0.0.\u{1fbf0}",
            "https://127.0.0.\u{1fbf9}",
            "https://exam%E2%80%8Bple.com",
            "https://%D0%B0.com",
            "https://[fe80::1%25eth0]",
            "https://127.0.0.0X1",
            "https://127.0x",
            "https://localhost/a/..",
        ] {
            refused(&format!("{url}/s3cret"));
        }
        for host in [
            "xn--strae-oqa.example",
            "xn--ls8h.example",
            "0x7f.example.com",
            "example.0xyz",
            "हिन्दी.भारत",
            "ที่นี่.ไทย",
            "cafe\u{301}.example",
            "ア\u{30fb}イ.example",
            // Digits of another script, in a right-to-left name.
            "\u{627}\u{661}\u{662}.example",
            "例え.中国",
        ] {
            allowed(&format!("https://{host}/s3cret"));
        }
    }

    fn decoded(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = text.as_bytes();
        while let Some((first, tail)) = rest.split_first() {
            let hex = |b: u8| char::from(b).to_digit(16);
            match tail {
                [a, b, after @ ..] if *first == b'%' && hex(*a).is_some() && hex(*b).is_some() => {
                    out.push(u8::try_from(hex(*a).unwrap() * 16 + hex(*b).unwrap()).unwrap());
                    rest = after;
                }
                _ => {
                    out.push(*first);
                    rest = tail;
                }
            }
        }
        out
    }

    proptest! {
        /// What is accepted keeps its host and path through the parser, apart from
        /// letter case, a dot at the end of an IPv4 address, the text of an IPv6 one and
        /// percent-encoding.
        #[test]
        fn an_accepted_url_keeps_its_host_and_path(
            host in proptest::collection::vec(
                proptest::sample::select(&[
                    "a", "Ex", "0", "1", "09", "127", "255", "256", "0x", "0x7f", "4294967296",
                    "-", "_", "%61", "xn--", "~", "!", "*", "'", "(", "{", "\"", "|", "<",
                ][..]),
                1..3,
            ).prop_map(|labels| labels.concat()),
            labels in proptest::collection::vec(
                proptest::sample::select(&["a", "1", "0", "127", "0x1", "example"][..]), 0..4),
            end in proptest::sample::select(&["", ".", ":443", ":8443", ":", ".:80"][..]),
            path in proptest::collection::vec(
                proptest::sample::select(&[
                    "/", ".", "..", "%2e", "%2E", "a", "%41", "%2f", "{", "`", "é", ";", "|",
                    "^", "[", "\"", "<",
                ][..]),
                0..7,
            ).prop_map(|pieces| pieces.concat()),
            query in proptest::sample::select(&["", "?x=1", "?../.."][..]),
        ) {
            let host = core::iter::once(host).chain(labels.iter().map(|l| (*l).into()))
                .collect::<Vec<String>>().join(".");
            let path = if path.is_empty() || path.starts_with('/') {
                path
            } else {
                format!("/{path}")
            };
            let url = format!("https://{host}{end}{path}{query}");
            if ensure_url_as_written(&url, "u").is_ok()
                && let Ok(parsed) = url::Url::parse(&url)
            {
                let parsed_host = parsed.host_str().unwrap_or_default();
                prop_assert_eq!(
                    parsed_host.trim_end_matches('.').to_ascii_lowercase(),
                    host.trim_end_matches('.').to_ascii_lowercase()
                );
                let written = if path.is_empty() { "/" } else { &path };
                prop_assert_eq!(decoded(parsed.path()), decoded(written));
            }
        }
    }
}

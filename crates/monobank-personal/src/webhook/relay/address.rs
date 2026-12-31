//! The address rules of `relay/1` for targets registered over HTTP and adopted ones,
//! and for their validation GET. Targets from code are trusted and skip them.
//!
//! A URL is read as the raw text it came as, the way go-monobank-sdk reads it with
//! Go's `net/url`, so both implementations accept and refuse the same URLs: the `url`
//! crate would quietly turn `127.1` into `127.0.0.1`, or `%65xample.com` into
//! `example.com`, where Go refuses both.

use std::borrow::Cow;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use monobank_core::{Error, ensure_url_as_written};

/// Why a URL cannot be a target. The text never quotes the URL, whose path is often a
/// secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UrlRefusal {
    /// Not a URL of a form the relay reads: `400 BAD_REQUEST`.
    Bad(Cow<'static, str>),
    /// A URL the relay may not send to: `422 TARGET_ADDRESS_FORBIDDEN`.
    Forbidden(&'static str),
}

/// Whether a target may not be at `addr`. IPv4: the special-purpose ranges `relay/1`
/// lists. IPv6: only global unicast (`2000::/3`, less a few ranges) and NAT64, whose
/// embedded IPv4 address is checked, as is 6to4's: the rule Go uses (an allow-list).
pub(crate) fn forbidden_addr(addr: IpAddr) -> bool {
    match addr {
        IpAddr::V4(v4) => forbidden_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = embedded_v4(v6) {
                return forbidden_v4(v4);
            }
            let bits = u128::from(v6);
            !in_net(bits, GLOBAL_UNICAST, 3)
                || FORBIDDEN_IN_GLOBAL
                    .iter()
                    .any(|&(net, len)| in_net(bits, net, len))
        }
    }
}

/// The IPv4 address in a NAT64 or 6to4 one.
fn embedded_v4(addr: Ipv6Addr) -> Option<Ipv4Addr> {
    let bits = u128::from(addr);
    let v4 = if in_net(bits, NAT64, 96) {
        // The low 32 bits.
        bits
    } else if in_net(bits, SIX_TO_FOUR, 16) {
        // Bits 16..48 from the top.
        bits >> 80
    } else {
        return None;
    };
    // The cast keeps exactly the 32 bits of the address.
    #[allow(clippy::cast_possible_truncation)]
    Some(Ipv4Addr::from(v4 as u32))
}

/// `relay/1`'s IPv4 ranges: the IANA special-purpose registry's "Globally Reachable =
/// False", as both SDKs list them (not the standard library's idea of "private").
const FORBIDDEN_V4: &[(u32, u32)] = &[
    (0x0000_0000, 8),  // 0.0.0.0/8
    (0x0a00_0000, 8),  // 10.0.0.0/8
    (0x6440_0000, 10), // 100.64.0.0/10
    (0x7f00_0000, 8),  // 127.0.0.0/8
    (0xa9fe_0000, 16), // 169.254.0.0/16
    (0xac10_0000, 12), // 172.16.0.0/12
    (0xc000_0000, 24), // 192.0.0.0/24
    (0xc000_0200, 24), // 192.0.2.0/24
    (0xc058_6300, 24), // 192.88.99.0/24
    (0xc0a8_0000, 16), // 192.168.0.0/16
    (0xc612_0000, 15), // 198.18.0.0/15
    (0xc633_6400, 24), // 198.51.100.0/24
    (0xcb00_7100, 24), // 203.0.113.0/24
    (0xe000_0000, 4),  // 224.0.0.0/4
    (0xf000_0000, 4),  // 240.0.0.0/4
];

const GLOBAL_UNICAST: u128 = 0x2000 << 112;
const NAT64: u128 = 0x0064_ff9b << 96;
const SIX_TO_FOUR: u128 = 0x2002 << 112;
/// The ranges inside `2000::/3` that are not for targets.
const FORBIDDEN_IN_GLOBAL: &[(u128, u32)] = &[
    (0x2001 << 112, 23), // IETF protocol assignments, Teredo included
    ((0x2001 << 112) | (0xdb8 << 96), 32), // documentation
    (0x3fff << 112, 20), // documentation
];

fn forbidden_v4(addr: Ipv4Addr) -> bool {
    let bits = u32::from(addr);
    FORBIDDEN_V4.iter().any(|&(net, len)| {
        let mask = u32::MAX.checked_shl(32 - len).unwrap_or(0);
        bits & mask == net
    })
}

fn in_net(bits: u128, net: u128, len: u32) -> bool {
    let mask = u128::MAX.checked_shl(128 - len).unwrap_or(0);
    bits & mask == net
}

/// [`forbidden_addr`] for an address a resolver gave: an IPv4-mapped IPv6 address is
/// its IPv4 address (what is then connected to), and one with a zone (scope id) is
/// forbidden.
pub(crate) fn forbidden_socket(addr: SocketAddr) -> bool {
    match addr {
        SocketAddr::V6(v6) if v6.scope_id() != 0 => true,
        _ => forbidden_addr(addr.ip().to_canonical()),
    }
}

/// Checks a target URL sent over HTTP: an absolute `https` URL without user
/// information or fragment, on port 443 or above 1024, whose host is a DNS name or an
/// IP address in canonical form, and not the relay's own ingress. An IP literal must be
/// globally reachable unless `allow_private`. Nothing in the URL may make a parser read
/// another one than is written, such as `..` in its path: the relay sends to what its
/// parser reads.
pub(crate) fn check_target_url(
    raw: &str,
    ingress: &str,
    allow_private: bool,
) -> Result<(), UrlRefusal> {
    const NOT_ABSOLUTE: UrlRefusal =
        UrlRefusal::Bad(Cow::Borrowed("it must be an absolute URL with a host"));
    // What core says of a `.` or `..` segment, which `relay/1` words in its own way.
    const DOTS: &str = "it must not have `.` or `..` in the path";
    let url = GoUrl::parse(raw).ok_or(NOT_ABSOLUTE)?;
    if url.scheme.is_empty() || url.opaque || url.host.is_empty() {
        return Err(NOT_ABSOLUTE);
    }
    if raw.contains('#') {
        return Err(UrlRefusal::Bad(Cow::Borrowed(
            "it must not have a fragment",
        )));
    }
    if url.scheme != "https" {
        return Err(UrlRefusal::Forbidden("it must be https"));
    }
    if url.user {
        return Err(UrlRefusal::Forbidden("it must not have user information"));
    }
    check_port(&url.host)?;
    check_host(&url.host, allow_private)?;
    if !ingress.is_empty()
        && let Some(ingress) = GoUrl::parse(ingress)
        && url.location() == ingress.location()
    {
        return Err(UrlRefusal::Forbidden("it is the relay's own ingress"));
    }
    // Last, so that the ingress has one answer however it is spelled.
    ensure_url_as_written(raw, "it").map_err(|error| {
        UrlRefusal::Bad(match error {
            Error::InvalidRequest(rule) if rule.message() == DOTS => {
                Cow::Borrowed(r#"the path has a segment "." or "..""#)
            }
            Error::InvalidRequest(rule) => Cow::Owned(rule.message().to_owned()),
            _ => Cow::Borrowed("it must be written as a parser reads it"),
        })
    })
}

/// Checks that the relay's own ingress URL has its host and port in the form a target
/// added over HTTP must have, so that comparing the two as text finds the ingress. It may
/// have what a target may not: a local address, any port, plain `http`. The caller has
/// parsed the rest of the URL. The error is the rule, without the URL.
pub(crate) fn check_ingress_url(raw: &str) -> Result<(), &'static str> {
    const NOT_ABSOLUTE: &str = "it must be an absolute URL with a host";
    let url = GoUrl::parse(raw).ok_or(NOT_ABSOLUTE)?;
    if url.scheme.is_empty() || url.opaque || url.host.is_empty() {
        return Err(NOT_ABSOLUTE);
    }
    if url.host.ends_with(b":") {
        return Err("the port is empty");
    }
    let (_, port) = split_host_port(&url.host);
    let number = std::str::from_utf8(port).ok().map(str::parse::<u16>);
    if !port.is_empty() && (port.starts_with(b"0") || !matches!(number, Some(Ok(_)))) {
        return Err("the port must be from 1 to 65535, without a leading zero");
    }
    match check_host(&url.host, true) {
        Ok(()) => Ok(()),
        Err(UrlRefusal::Forbidden(rule)) => Err(rule),
        Err(UrlRefusal::Bad(_)) => Err("the host is not valid"),
    }
}

fn check_port(host: &[u8]) -> Result<(), UrlRefusal> {
    const BAD_PORT: UrlRefusal =
        UrlRefusal::Forbidden("the port must be 443 or from 1025 to 65535");
    if host.ends_with(b":") {
        return Err(UrlRefusal::Forbidden("the port is empty"));
    }
    let (_, port) = split_host_port(host);
    if port.is_empty() {
        return Ok(());
    }
    // Digits only (the parser saw to it); a leading zero is not a port in canonical
    // form.
    let number = std::str::from_utf8(port)
        .ok()
        .and_then(|p| p.parse::<u32>().ok());
    match number {
        Some(n) if port.first() != Some(&b'0') && (n == 443 || (1025..=65535).contains(&n)) => {
            Ok(())
        }
        _ => Err(BAD_PORT),
    }
}

/// Checks the host's form: a DNS name, or an IP address in canonical form that is
/// globally reachable unless `allow_private`.
fn check_host(host: &[u8], allow_private: bool) -> Result<(), UrlRefusal> {
    const NOT_GLOBAL: UrlRefusal = UrlRefusal::Forbidden("the address is not globally reachable");
    if host.contains(&b'%') {
        return Err(UrlRefusal::Forbidden("the host must not be escaped"));
    }
    // Before the letter case is changed: some other letters have ASCII ones as their
    // lower case, such as U+212A.
    if !host.is_ascii() {
        return Err(UrlRefusal::Forbidden(
            "the host must be ASCII, a name in its xn-- form",
        ));
    }
    let (name, _) = split_host_port(host);
    let name = name.to_ascii_lowercase();
    if host.starts_with(b"[") {
        let addr = std::str::from_utf8(&name)
            .ok()
            .and_then(|text| text.parse::<Ipv6Addr>().ok().map(|addr| (text, addr)));
        return match addr {
            Some((text, addr)) if addr.to_string() == text => {
                if !allow_private && forbidden_addr(IpAddr::V6(addr)) {
                    Err(NOT_GLOBAL)
                } else {
                    Ok(())
                }
            }
            _ => Err(UrlRefusal::Forbidden(
                "the host must be an IPv6 address in canonical form",
            )),
        };
    }
    if let Some(text) = std::str::from_utf8(&name).ok()
        && let Ok(addr) = text.parse::<Ipv4Addr>()
    {
        if addr.to_string() != text {
            return Err(UrlRefusal::Forbidden(
                "the host must be an IP address in canonical form",
            ));
        }
        if !allow_private && forbidden_addr(IpAddr::V4(addr)) {
            return Err(NOT_GLOBAL);
        }
        return Ok(());
    }
    if !valid_dns_name(&name) {
        return Err(UrlRefusal::Forbidden(
            "the host must be a DNS name or an IP address in canonical form",
        ));
    }
    Ok(())
}

/// Whether `host` (lower case) is a DNS name of letters, digits and hyphens whose last
/// label is not a number. Resolvers read `2130706433`, `0x7f.1` and `127.1` as IPv4
/// addresses, so a name whose last label is all digits, or `0x` and hex digits, is not
/// a name.
fn valid_dns_name(host: &[u8]) -> bool {
    let host = host.strip_suffix(b".").unwrap_or(host);
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let mut last: &[u8] = &[];
    for label in host.split(|&b| b == b'.') {
        let ok = !label.is_empty()
            && label.len() <= 63
            && label.first() != Some(&b'-')
            && label.last() != Some(&b'-')
            && label
                .iter()
                .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !ok {
            return false;
        }
        last = label;
    }
    if last.iter().all(u8::is_ascii_digit) {
        return false;
    }
    match last.strip_prefix(b"0x") {
        Some(hex) => !hex.iter().all(u8::is_ascii_hexdigit),
        None => true,
    }
}

/// Whether two URLs are the same as `relay/1` compares them: scheme and host in lower
/// case, a default port dropped, path and query exactly.
pub(crate) fn same_url(a: &str, b: &str) -> bool {
    match (GoUrl::parse(a), GoUrl::parse(b)) {
        (Some(a), Some(b)) => a.identity() == b.identity(),
        _ => false,
    }
}

/// A URL as Go's `net/url.Parse` (Go 1.27) reads it: the parts the address rules look
/// at. `None` where Go returns an error.
struct GoUrl<'a> {
    /// In lower case; empty for a relative URL.
    scheme: String,
    /// A scheme followed by something other than `/`, such as `mailto:x`.
    opaque: bool,
    user: bool,
    /// The host with its port, unescaped, brackets kept: Go's `URL.Host`.
    host: Vec<u8>,
    /// The path as it came (escaped); Go's `URL.Path` is its unescaped form.
    raw_path: &'a str,
    path: Vec<u8>,
    query: Option<&'a str>,
}

impl<'a> GoUrl<'a> {
    fn parse(raw: &'a str) -> Option<Self> {
        if raw.bytes().any(|b| b < b' ' || b == 0x7f) {
            return None;
        }
        let without_fragment = raw.split_once('#').map_or(raw, |(url, _)| url);
        let (scheme, rest) = go_scheme(without_fragment)?;
        let scheme = scheme.to_ascii_lowercase();
        let (rest, query) = if rest.ends_with('?') && rest.matches('?').count() == 1 {
            (rest.get(..rest.len() - 1)?, Some(""))
        } else {
            match rest.split_once('?') {
                Some((rest, query)) => (rest, Some(query)),
                None => (rest, None),
            }
        };
        let mut url = Self {
            scheme,
            opaque: false,
            user: false,
            host: Vec::new(),
            raw_path: "",
            path: Vec::new(),
            query,
        };
        if !rest.starts_with('/') {
            if !url.scheme.is_empty() {
                url.opaque = true;
                return Some(url);
            }
            // A relative path whose first segment has a colon: Go refuses it.
            let first = rest.split('/').next().unwrap_or("");
            if first.contains(':') {
                return None;
            }
        }
        let mut path = rest;
        if let Some(after) = rest.strip_prefix("//")
            && (!url.scheme.is_empty() || !rest.starts_with("///"))
        {
            let (authority, tail) = match after.find('/') {
                Some(at) => (after.get(..at)?, after.get(at..)?),
                None => (after, ""),
            };
            path = tail;
            let (user, host) = match authority.rfind('@') {
                Some(at) => (Some(authority.get(..at)?), authority.get(at + 1..)?),
                None => (None, authority),
            };
            url.host = go_host(&url.scheme, host)?;
            if let Some(user) = user {
                if !valid_userinfo(user) {
                    return None;
                }
                go_unescape(user, Mode::Other)?;
                url.user = true;
            }
        }
        url.path = go_unescape(path, Mode::Other)?;
        url.raw_path = path;
        Some(url)
    }

    /// What the relay's ingress is compared by: wider than [`same_url`], as servers take
    /// more than one spelling of a path for the same. The scheme and the query do not
    /// count, nor a trailing dot of the host, nor how the path is escaped, or slashes
    /// and dots in it that change nothing. The host and the port have one spelling:
    /// [`check_ingress_url`] and [`check_target_url`] refuse the others. An IPv6 address
    /// with an IPv4 one in it (NAT64, 6to4, IPv4-mapped) is compared as that one.
    fn location(&self) -> Vec<u8> {
        let (name, port) = split_host_port(&self.host);
        let mut name = name.to_ascii_lowercase();
        if name.ends_with(b".") {
            name.pop();
        }
        let v4 = std::str::from_utf8(&name)
            .ok()
            .and_then(|name| name.parse::<Ipv6Addr>().ok())
            .and_then(|v6| v6.to_ipv4_mapped().or_else(|| embedded_v4(v6)));
        if let Some(v4) = v4 {
            name = v4.to_string().into_bytes();
        }
        let port = if port == b"443" || port == b"80" {
            &[][..]
        } else {
            port
        };
        let mut out = name;
        out.push(b':');
        out.extend_from_slice(port);
        let mut rooted = Vec::with_capacity(self.path.len() + 1);
        rooted.push(b'/');
        rooted.extend_from_slice(&self.path);
        out.extend_from_slice(&clean_path(&rooted));
        out
    }

    /// The URL as `relay/1` compares URLs: scheme and host in lower case, a default port
    /// dropped, the path (escaped as Go's `EscapedPath`) and the query exactly.
    fn identity(&self) -> Vec<u8> {
        let (name, port) = split_host_port(&self.host);
        let name = name.to_ascii_lowercase();
        let default =
            (self.scheme == "https" && port == b"443") || (self.scheme == "http" && port == b"80");
        let mut out = self.scheme.as_bytes().to_vec();
        out.extend_from_slice(b"://");
        if name.contains(&b':') {
            out.push(b'[');
            out.extend_from_slice(&name);
            out.push(b']');
        } else {
            out.extend_from_slice(&name);
        }
        if !port.is_empty() && !default {
            out.push(b':');
            out.extend_from_slice(port);
        }
        if valid_encoded_path(self.raw_path) {
            out.extend_from_slice(self.raw_path.as_bytes());
        } else {
            escape_path(&self.path, &mut out);
        }
        if let Some(query) = self.query {
            out.push(b'?');
            out.extend_from_slice(query.as_bytes());
        }
        out
    }
}

/// Go's `getScheme`: the scheme and the rest, `("", raw)` for a relative URL, `None`
/// for a URL that starts with `:`.
fn go_scheme(raw: &str) -> Option<(&str, &str)> {
    for (i, c) in raw.bytes().enumerate() {
        match c {
            b'a'..=b'z' | b'A'..=b'Z' => {}
            b'0'..=b'9' | b'+' | b'-' | b'.' if i > 0 => {}
            b':' if i == 0 => return None,
            b':' => return Some((raw.get(..i)?, raw.get(i + 1..)?)),
            _ => return Some(("", raw)),
        }
    }
    Some(("", raw))
}

/// Go's `parseHost`: the host with its port, unescaped.
fn go_host(scheme: &str, host: &str) -> Option<Vec<u8>> {
    match host.rfind('[') {
        Some(open) if open > 0 => None,
        Some(_) => {
            let close = host.rfind(']')?;
            let port = host.get(close + 1..)?;
            if !valid_optional_port(port) {
                return None;
            }
            let inner = host.get(1..close)?;
            let (addr, zone) = match inner.find("%25") {
                Some(at) => (inner.get(..at)?, Some(inner.get(at..)?)),
                None => (inner, None),
            };
            let mut unescaped = go_unescape(addr, Mode::Host)?;
            let addr_text = String::from_utf8(unescaped.clone()).ok()?;
            if let Some(zone) = zone {
                let zone = go_unescape(zone, Mode::Zone)?;
                // `%25` became `%`: a zone needs something after it.
                if zone.len() < 2 {
                    return None;
                }
                unescaped.extend_from_slice(&zone);
            }
            // Only an IPv6 address may be in brackets: an IPv4 one is refused, an
            // IPv4-mapped one is not.
            addr_text.parse::<Ipv6Addr>().ok()?;
            let mut out = Vec::with_capacity(host.len());
            out.push(b'[');
            out.extend_from_slice(&unescaped);
            out.push(b']');
            out.extend_from_slice(port.as_bytes());
            Some(out)
        }
        None => {
            if let Some(first) = host.find(':') {
                let last = host.rfind(':').unwrap_or(first);
                // Go 1.27 allows one colon in an http or https host: its port.
                let at = if last != first && (scheme == "http" || scheme == "https") {
                    return None;
                } else {
                    last
                };
                if !valid_optional_port(host.get(at..)?) {
                    return None;
                }
            }
            go_unescape(host, Mode::Host)
        }
    }
}

/// Go's `validOptionalPort`: empty, or `:` and digits.
fn valid_optional_port(port: &str) -> bool {
    port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|digits| digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Go's `splitHostPort` on `URL.Host`: the name without brackets, and the port.
fn split_host_port(host: &[u8]) -> (&[u8], &[u8]) {
    let mut name = host;
    let mut port: &[u8] = &[];
    if let Some(colon) = host.iter().rposition(|&b| b == b':')
        && let (Some(before), Some(after)) = (host.get(..colon), host.get(colon + 1..))
        && after.iter().all(u8::is_ascii_digit)
    {
        name = before;
        port = after;
    }
    if let Some(inner) = name.strip_prefix(b"[").and_then(|n| n.strip_suffix(b"]")) {
        name = inner;
    }
    (name, port)
}

/// Go's `validUserinfo`.
fn valid_userinfo(user: &str) -> bool {
    user.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '-' | '.'
                    | '_'
                    | ':'
                    | '~'
                    | '!'
                    | '$'
                    | '&'
                    | '\''
                    | '('
                    | ')'
                    | '*'
                    | '+'
                    | ','
                    | ';'
                    | '='
                    | '%'
                    | '@'
            )
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Host,
    Zone,
    /// The path and user information: escapes are checked, nothing else.
    Other,
}

/// Go's `shouldEscape(c, encodeHost)`, which `encodeZone` shares.
fn host_should_escape(c: u8) -> bool {
    !(c.is_ascii_alphanumeric()
        || matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
                | b'-'
                | b'_'
                | b'.'
                | b'~'
        ))
}

/// Go's `shouldEscape(c, encodePath)`.
fn path_should_escape(c: u8) -> bool {
    !(c.is_ascii_alphanumeric()
        || matches!(
            c,
            b'-' | b'_'
                | b'.'
                | b'~'
                | b'$'
                | b'&'
                | b'+'
                | b','
                | b'/'
                | b':'
                | b';'
                | b'='
                | b'@'
        ))
}

/// Go's `unescape` in the modes the rules use.
fn go_unescape(text: &str, mode: Mode) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&c) = bytes.get(i) {
        if c == b'%' {
            let pair = bytes.get(i + 1..i + 3)?;
            let &[first, second] = pair else {
                return None;
            };
            let (Some(high), Some(low)) = (hex_value(first), hex_value(second)) else {
                return None;
            };
            let value = (high << 4) | low;
            let is_25 = pair == b"25";
            // In a host, `%` may escape only non-ASCII bytes, and itself in a zone.
            if mode == Mode::Host && high < 8 && !is_25 {
                return None;
            }
            if mode == Mode::Zone && !is_25 && value != b' ' && host_should_escape(value) {
                return None;
            }
            out.push(value);
            i += 3;
        } else {
            if matches!(mode, Mode::Host | Mode::Zone) && c < 0x80 && host_should_escape(c) {
                return None;
            }
            out.push(c);
            i += 1;
        }
    }
    Some(out)
}

fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Go's `validEncoded(s, encodePath)`.
fn valid_encoded_path(path: &str) -> bool {
    path.bytes().all(|c| {
        matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'@'
                | b'['
                | b']'
                | b'%'
        ) || !path_should_escape(c)
    })
}

/// Go's `escape(path, encodePath)`.
fn escape_path(path: &[u8], out: &mut Vec<u8>) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &c in path {
        if path_should_escape(c) {
            out.push(b'%');
            out.extend(
                [c >> 4, c & 15]
                    .iter()
                    .filter_map(|&n| HEX.get(usize::from(n)).copied()),
            );
        } else {
            out.push(c);
        }
    }
}

/// Go's `path.Clean` of a rooted path: no empty, `.` or `..` segments, and no trailing
/// slash but the root's.
fn clean_path(path: &[u8]) -> Vec<u8> {
    let mut segments: Vec<&[u8]> = Vec::new();
    for segment in path.split(|&b| b == b'/') {
        match segment {
            b"" | b"." => {}
            b".." => {
                segments.pop();
            }
            _ => segments.push(segment),
        }
    }
    let mut out = Vec::with_capacity(path.len());
    for segment in &segments {
        out.push(b'/');
        out.extend_from_slice(segment);
    }
    if out.is_empty() {
        out.push(b'/');
    }
    out
}

#[cfg(test)]
mod tests {
    //! Expected values: plans/webhook-relay.md ("Target address rules") and
    //! go-monobank-sdk's `webhook/relay/address_test.go` and
    //! `TestIngressIsRefusedHoweverItIsSpelled`, case by case.

    use super::*;

    fn bad(result: &Result<(), UrlRefusal>) -> bool {
        matches!(result, Err(UrlRefusal::Bad(_)))
    }

    fn forbidden(result: &Result<(), UrlRefusal>) -> bool {
        matches!(result, Err(UrlRefusal::Forbidden(_)))
    }

    /// The first and the last address of a network.
    fn ends(net: &str) -> (IpAddr, IpAddr) {
        let (addr, len) = net.split_once('/').unwrap();
        let addr: IpAddr = addr.parse().unwrap();
        let len: u32 = len.parse().unwrap();
        match addr {
            IpAddr::V4(v4) => {
                let bits = u32::from(v4);
                let host = u32::MAX.checked_shr(len).unwrap_or(0);
                (
                    IpAddr::V4(Ipv4Addr::from(bits & !host)),
                    IpAddr::V4(Ipv4Addr::from(bits | host)),
                )
            }
            IpAddr::V6(v6) => {
                let bits = u128::from(v6);
                let host = u128::MAX.checked_shr(len).unwrap_or(0);
                (
                    IpAddr::V6(Ipv6Addr::from(bits & !host)),
                    IpAddr::V6(Ipv6Addr::from(bits | host)),
                )
            }
        }
    }

    /// IPv4 as `relay/1` lists the ranges; IPv6 by its rule: everything but `2000::/3`
    /// and `64:ff9b::/96`, less some ranges.
    const FORBIDDEN_RANGES: &[&str] = &[
        "0.0.0.0/8",
        "10.0.0.0/8",
        "100.64.0.0/10",
        "127.0.0.0/8",
        "169.254.0.0/16",
        "172.16.0.0/12",
        "192.0.0.0/24",
        "192.0.2.0/24",
        "192.88.99.0/24",
        "192.168.0.0/16",
        "198.18.0.0/15",
        "198.51.100.0/24",
        "203.0.113.0/24",
        "224.0.0.0/4",
        "240.0.0.0/4",
        "::/128",
        "::1/128",
        "::ffff:0:0/96",
        "64:ff9b:1::/48",
        "100::/64",
        "2001::/23",
        "2001:db8::/32",
        "3fff::/20",
        "4000::/2",
        "8000::/1",
        "fc00::/7",
        "fe80::/10",
        "ff00::/8",
    ];

    #[test]
    fn every_listed_range_is_forbidden() {
        for net in FORBIDDEN_RANGES {
            let (first, last) = ends(net);
            assert!(forbidden_addr(first), "first address of {net}");
            assert!(forbidden_addr(last), "last address of {net}");
        }
        for addr in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "100.63.255.255",
            "100.128.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.1.255",
            "198.17.255.255",
            "198.20.0.0",
            "223.255.255.255",
            "2a00:1450:4001:82a::200e",
            "2001:4860:4860::8888",
            "2001:db9::1",
            "2002:808:808::1",
            "64:ff9b::808:808",
        ] {
            assert!(!forbidden_addr(addr.parse().unwrap()), "{addr}");
        }
    }

    #[test]
    fn an_embedded_ipv4_address_is_checked() {
        for addr in [
            "64:ff9b::7f00:1",  // 127.0.0.1 in the well-known NAT64 prefix
            "64:ff9b::a00:1",   // 10.0.0.1
            "2002:7f00:1::1",   // 6to4 of 127.0.0.1
            "2002:c0a8:101::1", // 6to4 of 192.168.1.1
        ] {
            assert!(forbidden_addr(addr.parse().unwrap()), "{addr}");
        }
    }

    /// Outside `2000::/3` and `64:ff9b::/96`, or in the ranges inside `2000::/3` that are
    /// not for targets.
    const FORBIDDEN_IPV6: &[&str] = &[
        "::",
        "::1",
        "::7f00:1",
        "::a00:1",
        "::808:808",
        "::ffff:808:808",
        "::ffff:0:7f00:1",
        "64:ff9a:ffff:ffff:ffff:ffff:ffff:ffff",
        "64:ff9b::1:0:0",
        "64:ff9b:1::",
        "64:ff9b:1::808:808",
        "64:ff9b:1:ffff:ffff:ffff:ffff:ffff",
        "100::1",
        "100:0:0:1::",
        "1fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        "2001::",
        "2001::1",
        "2001:2::",
        "2001:10::",
        "2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff",
        "2001:db8::",
        "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff",
        "3fff::",
        "3fff:fff:ffff:ffff:ffff:ffff:ffff:ffff",
        "4000::",
        "4000::1",
        "5f00::",
        "fc00::1",
        "fe80::1",
        "fec0::",
        "ff02::1",
    ];

    #[test]
    fn ipv6_targets_are_an_allow_list() {
        for addr in FORBIDDEN_IPV6 {
            assert!(forbidden_addr(addr.parse().unwrap()), "{addr}");
        }
        for addr in [
            "2000::",
            "2000:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:200::",
            "2001:db7:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:db9::",
            "2002:808:808::1",
            "3ffe:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "3fff:1000::",
            "3fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "64:ff9b::808:808",
        ] {
            assert!(!forbidden_addr(addr.parse().unwrap()), "{addr}");
        }
    }

    #[test]
    fn resolved_addresses_are_unmapped_and_a_zone_is_forbidden() {
        use std::net::SocketAddrV6;
        let mapped = |v4: &str| {
            let v4: Ipv4Addr = v4.parse().unwrap();
            SocketAddr::V6(SocketAddrV6::new(v4.to_ipv6_mapped(), 443, 0, 0))
        };
        assert!(!forbidden_socket(mapped("8.8.8.8")), "a mapped A record");
        assert!(forbidden_socket(mapped("10.0.0.1")));
        assert!(forbidden_socket("127.0.0.1:443".parse().unwrap()));
        assert!(!forbidden_socket("93.184.216.34:443".parse().unwrap()));
        let global: Ipv6Addr = "2a00:1450:4001:82a::200e".parse().unwrap();
        assert!(!forbidden_socket(SocketAddr::V6(SocketAddrV6::new(
            global, 443, 0, 0
        ))));
        assert!(
            forbidden_socket(SocketAddr::V6(SocketAddrV6::new(global, 443, 0, 3))),
            "a zone"
        );
    }

    #[test]
    fn ipv6_literals_follow_the_allow_list() {
        for addr in FORBIDDEN_IPV6 {
            let addr: Ipv6Addr = addr.parse().unwrap();
            let raw = format!("https://[{addr}]/hook");
            assert!(forbidden(&check_target_url(&raw, "", false)), "{raw}");
            assert_eq!(
                check_target_url(&raw, "", true),
                Ok(()),
                "{raw} with private targets allowed"
            );
        }
    }

    #[test]
    fn target_urls() {
        const INGRESS: &str = "https://relay.example/mono/hook?k=1";
        let long_label = format!("https://{}.example/hook", "a".repeat(64));
        // (url, allow_private, expected): None allowed, Some(true) Bad, Some(false)
        // Forbidden.
        let cases: Vec<(&str, bool, Option<bool>)> = vec![
            ("https://example.com/hook", false, None),
            ("https://Example.COM:8443/hook?x=1", false, None),
            ("https://example.com:443/hook", false, None),
            ("https://example.com:1025/hook", false, None),
            ("https://example.com./hook", false, None),
            ("https://xn--bcher-kva.example/hook", false, None),
            ("https://93.184.216.34/hook", false, None),
            ("https://[2a00:1450:4001:82a::200e]/hook", false, None),
            ("https://[2A00:1450:4001:82A::200E]/hook", false, None),
            ("https://relay.example/mono/hook", false, Some(false)),
            ("https://relay.example/mono/hook?k=2", false, Some(false)),
            ("HTTPS://example.com/hook", false, None),
            ("/hook", false, Some(true)),
            ("example.com/hook", false, Some(true)),
            ("https:///hook", false, Some(true)),
            ("https://example.com/hook#part", false, Some(true)),
            ("https://example.com/hook#", false, Some(true)),
            ("mailto:someone@example.com", false, Some(true)),
            ("https://exa mple.com/", false, Some(true)),
            ("http://example.com/hook", false, Some(false)),
            ("ftp://example.com/hook", false, Some(false)),
            ("https://user:pass@example.com/hook", false, Some(false)),
            ("https://user@example.com/hook", false, Some(false)),
            ("https://example.com:80/hook", false, Some(false)),
            ("https://example.com:1024/hook", false, Some(false)),
            ("https://example.com:0443/hook", false, Some(false)),
            ("https://example.com:65536/hook", false, Some(false)),
            ("https://example.com:0/hook", false, Some(false)),
            ("https://example.com:08443/hook", false, Some(false)),
            ("https://example.com:/hook", false, Some(false)),
            ("https://0x7f.1/hook", false, Some(false)),
            ("https://2130706433/hook", false, Some(false)),
            ("https://127.1/hook", false, Some(false)),
            ("https://127.0.0.01/hook", false, Some(false)),
            ("https://0177.0.0.1/hook", false, Some(false)),
            ("https://1.2.3/hook", false, Some(false)),
            ("https://0x7f000001/hook", false, Some(false)),
            ("https://127.0.0.1/hook", false, Some(false)),
            ("https://10.1.2.3/hook", false, Some(false)),
            ("https://[::1]/hook", false, Some(false)),
            ("https://[::ffff:8.8.8.8]/hook", false, Some(false)),
            ("https://[::ffff:127.0.0.1]/hook", false, Some(false)),
            ("https://[fe80::1%25eth0]/hook", false, Some(false)),
            ("https://[2a00:1450:0::1]/hook", false, Some(false)),
            ("https://[93.184.216.34]/hook", false, Some(true)),
            ("https://exa_mple.com/hook", false, Some(false)),
            ("https://bücher.example/hook", false, Some(false)),
            // In lower case these two are ASCII: k and i.
            ("https://e\u{212a}ample.com/x", false, Some(false)),
            ("https://\u{130}ngress.example/x", false, Some(false)),
            ("https://%65xample.com/hook", false, Some(true)),
            ("https://-example.com/hook", false, Some(false)),
            ("https://example..com/hook", false, Some(false)),
            (&long_label, false, Some(false)),
            ("https://relay.example/mono/hook?k=1", false, Some(false)),
            (
                "https://RELAY.example:443/mono/hook?k=1",
                false,
                Some(false),
            ),
            ("https://10.1.2.3/hook", true, None),
            ("https://[::1]:8443/hook", true, None),
            ("http://10.1.2.3/hook", true, Some(false)),
            ("https://0x7f.1/hook", true, Some(false)),
            ("https://relay.example/mono/hook?k=1", true, Some(false)),
            // Rust-side cases of the same rules.
            ("https://example.com:abc/hook", false, Some(true)),
            ("https://example.com/a%zzb", false, Some(true)),
            ("https://exa\u{1}mple.com/hook", false, Some(true)),
            ("https://example.com/ho\u{7f}ok", false, Some(true)),
            ("https://[2a00::1/hook", false, Some(true)),
            ("https://[2a00::1]x/hook", false, Some(true)),
            ("1https://example.com/hook", false, Some(true)),
            ("https://%25example.com/hook", false, Some(false)),
            ("https://ex%C3%BCample.com/hook", false, Some(false)),
            ("https://example.com", false, None),
            ("https://example.com?x=1", false, None),
        ];
        for (url, allow_private, expected) in cases {
            let got = check_target_url(url, INGRESS, allow_private);
            match expected {
                None => assert_eq!(got, Ok(()), "{url}"),
                Some(true) => assert!(bad(&got), "{url}: {got:?}"),
                Some(false) => assert!(forbidden(&got), "{url}: {got:?}"),
            }
            let text = match got {
                Ok(()) => continue,
                Err(UrlRefusal::Bad(text)) => text,
                Err(UrlRefusal::Forbidden(text)) => text.into(),
            };
            assert!(!text.contains("hook"), "the error never quotes the URL");
        }
    }

    /// U+212A lowercases to `k` and U+0130 to `i` with a dot: the host is looked at as it
    /// was sent, before its letter case is changed.
    #[test]
    fn a_host_of_other_letters_is_never_read_as_an_ascii_one() {
        const TEXT: &str = "the host must be ASCII, a name in its xn-- form";
        for raw in [
            "https://\u{212a}yiv.example/hook",
            "https://example.\u{212a}yiv/hook",
            "https://\u{130}vano.example/hook",
            "https://b\u{fc}cher.example/hook",
            "https://ex\u{ff41}mple.com/hook",
            "https://1\u{3002}1.1.1/hook",
        ] {
            assert!(
                matches!(
                    check_target_url(raw, "", true),
                    Err(UrlRefusal::Forbidden(text)) if text == TEXT
                ),
                "{raw}"
            );
        }
        // Nor taken for the same URL, or for the ingress.
        assert!(!same_url(
            "https://\u{212a}yiv.example/hook",
            "https://kyiv.example/hook"
        ));
        assert_eq!(
            check_target_url(
                "https://kyiv.example/hook",
                "https://\u{212a}yiv.example/other",
                false
            ),
            Ok(())
        );
    }

    /// `ensure_url_as_written`: nothing that a parser reads as another URL.
    #[test]
    fn a_target_url_is_sent_to_as_it_is_written() {
        for raw in [
            "https://example.com/a/../hook",
            "https://example.com/./hook",
            "https://example.com/a/%2e%2E/hook",
            "https://example.com/a\\hook",
            "https://example.com/ho\u{a0}ok",
            "https://example.com/ho ok",
            "https://example.com/hook?a=%zz",
            "https://example.com/hook?a=\\",
        ] {
            let got = check_target_url(raw, "", true);
            assert!(bad(&got), "{raw}: {got:?}");
        }
        for raw in [
            "https://example.com/hook?a=../b",
            "https://example.com/a//hook",
            "https://example.com/%20%2F?x=%00",
            "https://example.com/\u{433}\u{430}\u{43a}",
        ] {
            assert_eq!(check_target_url(raw, "", false), Ok(()), "{raw}");
        }
        // The ingress has one answer however it is spelled.
        assert!(forbidden(&check_target_url(
            "https://relay.example/x/../hook",
            "https://relay.example/hook",
            false
        )));
    }

    #[test]
    fn the_ingress_is_refused_however_it_is_spelled() {
        const INGRESS: &str = "https://relay.example/mono/hook";
        for raw in [
            INGRESS,
            "https://RELAY.example/mono/hook",
            "https://relay.example:443/mono/hook",
            "https://relay.example./mono/hook",
            "https://relay.example/mono/hook?",
            "https://relay.example/mono/hook?x=1",
            "https://relay.example/mono/hook/",
            "https://relay.example/mono/hook/?x=1",
            "https://relay.example/mono/%68ook",
            "https://relay.example/m%6Fno/hook",
            "https://relay.example//mono/./hook",
            "https://relay.example/mono/x/../hook",
            "https://relay.example/mono/x/%2e%2E/hook",
        ] {
            assert!(forbidden(&check_target_url(raw, INGRESS, false)), "{raw}");
            assert!(
                forbidden(&check_target_url(INGRESS, raw, false)),
                "ingress {raw}"
            );
        }
        for raw in [
            "https://relay.example/",
            "https://relay.example/mono/hook2",
            "https://relay.example/mono/Hook",
            "https://relay.example:8443/mono/hook",
            "https://other.example/mono/hook",
        ] {
            assert_eq!(check_target_url(raw, INGRESS, false), Ok(()), "{raw}");
        }
        assert!(forbidden(&check_target_url(
            "https://XN--bcher-kva.example/hook",
            "https://xn--bcher-kva.example/hook",
            false
        )));
        assert!(forbidden(&check_target_url(
            "https://relay.example",
            "https://relay.example/",
            false
        )));
        assert!(forbidden(&check_target_url(
            INGRESS,
            "http://relay.example:80/mono/hook",
            false
        )));
    }

    /// NAT64, 6to4 and IPv4-mapped: the same address in another form. The rows are those
    /// of go-monobank-sdk's `TestCheckTargetURL_ingressInAnotherForm`.
    #[test]
    fn the_ingress_is_refused_in_another_form_of_its_address() {
        // The host, and whether it may be a target where private ones are not allowed.
        const SAME: &[(&str, bool)] = &[
            ("93.184.216.34", true),
            ("[64:ff9b::5db8:d822]", true), // RFC 6052, section 2.1
            ("[2002:5db8:d822::]", true),   // RFC 3056, section 2
            // The rest does not count, as for a forbidden address.
            ("[2002:5db8:d822:1::1]", true),
            ("[::ffff:93.184.216.34]", false), // RFC 4291, section 2.5.5.2
        ];
        const OTHER: &[&str] = &[
            "93.184.216.35",
            "[64:ff9b::5db8:d823]",
            "[2002:5db8:d823::]",
            "[::ffff:93.184.216.35]",
            "[2606:4700::5db8:d822]",
            "[64:ff9b:1::5db8:d822]",
            "93-184-216-34.example",
        ];
        const OWN: Result<(), UrlRefusal> =
            Err(UrlRefusal::Forbidden("it is the relay's own ingress"));
        for (ingress, _) in SAME {
            let hook = format!("https://{ingress}/mono/hook");
            for (target, public) in SAME {
                let check = |rest: &str, private| {
                    check_target_url(&format!("https://{target}{rest}"), &hook, private)
                };
                assert_eq!(check("/mono/hook", true), OWN, "{target}, {ingress}");
                assert_eq!(check("/other", true), Ok(()), "{target}, {ingress}");
                assert_eq!(
                    check(":8443/mono/hook", true),
                    Ok(()),
                    "{target}, {ingress}"
                );
                if *public {
                    assert_eq!(check("/mono/hook", false), OWN, "{target}, {ingress}");
                }
                assert_eq!(check("/other", false).is_ok(), *public, "{target}");
            }
            for other in OTHER {
                let other = format!("https://{other}/mono/hook");
                assert_eq!(
                    check_target_url(&other, &hook, true),
                    Ok(()),
                    "{other}, {hook}"
                );
                assert_eq!(
                    check_target_url(&hook, &other, true),
                    Ok(()),
                    "{hook}, {other}"
                );
            }
        }
    }

    #[test]
    fn urls_are_the_same_as_relay_1_compares_them() {
        for (a, b) in [
            ("https://example.com/hook", "HTTPS://EXAMPLE.com/hook"),
            ("https://example.com/hook", "https://example.com:443/hook"),
            ("http://example.com/hook", "http://example.com:80/hook"),
            (
                "https://example.com/hook?a=1",
                "https://example.com/hook?a=1",
            ),
            ("https://[2a00::1]/x", "https://[2A00::1]:443/x"),
            ("https://example.com/hook?", "https://example.com/hook?"),
        ] {
            assert!(same_url(a, b), "{a} = {b}");
        }
        for (a, b) in [
            ("https://example.com/hook", "https://example.com/Hook"),
            ("https://example.com/hook", "https://example.com/hook/"),
            ("https://example.com/hook", "https://example.com/hook?"),
            (
                "https://example.com/hook?a=1",
                "https://example.com/hook?A=1",
            ),
            ("https://example.com/hook", "https://example.com:8443/hook"),
            ("https://example.com/hook", "http://example.com/hook"),
            ("https://example.com:80/hook", "https://example.com/hook"),
            ("https://example.com/%68ook", "https://example.com/hook"),
        ] {
            assert!(!same_url(a, b), "{a} != {b}");
        }
    }
}

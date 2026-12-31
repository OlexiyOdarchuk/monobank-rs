//! The proxy of the environment for the blocking client, chosen by the rules the async
//! client uses: reqwest 0.13 reads it through hyper-util's `Matcher::from_system`
//! (`hyper-util` 0.1.22, `src/client/proxy/matcher.rs`), which, without reqwest's
//! `system-proxy` feature, reads only the environment. This is a port of those rules,
//! so the two clients agree; a test checks it against hyper-util itself.
//!
//! ureq's own `Proxy::try_from_env` takes the first of `ALL_PROXY`, `HTTPS_PROXY` and
//! `HTTP_PROXY` whatever the scheme, reads them in a CGI script, where a request header
//! (`Proxy:`) can set `HTTP_PROXY`, and accepts SOCKS, which panics on every request
//! without ureq's `socks-proxy` feature. Pure: the variables come in as arguments.

use std::net::IpAddr;

use http::Uri;
use http::uri::Scheme;
use url::Url;

/// What the environment names for a base URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EnvProxy {
    /// The scheme and authority of an `http` or `https` proxy.
    Url(String),
    /// A SOCKS proxy, which the blocking client cannot use.
    Socks,
}

/// The proxy for requests to `base`, or `None` for a direct connection. `is_cgi`
/// says whether `REQUEST_METHOD` is set (to anything, even empty or not UTF-8); `var`
/// reads a variable that is set and UTF-8 (`std::env::var` in the client).
///
/// - In a CGI script, no proxy at all: a client's `Proxy:` header arrives there as
///   `HTTP_PROXY`.
/// - Each pair of names is read upper case first, and the first one that is set wins,
///   even when empty: `HTTPS_PROXY=""` hides `https_proxy`.
/// - `https`: `HTTPS_PROXY`, `http`: `HTTP_PROXY`; when that value does not parse as a
///   proxy, `ALL_PROXY`. A proxy is `http`, `https`, SOCKS, or a value with no scheme,
///   taken as `http`; it needs a host.
/// - `NO_PROXY` that matches the host means no proxy (see [`no_proxy_contains`]).
///
/// The URL is the scheme and authority alone (`http://user:pass@host:port`), so ureq
/// reads it as hyper-util did.
pub(crate) fn proxy_for(
    base: &Url,
    is_cgi: bool,
    var: impl Fn(&str) -> Option<String>,
) -> Option<EnvProxy> {
    if is_cgi {
        return None;
    }
    let first = |names: [&str; 2]| names.iter().find_map(|name| var(name)).unwrap_or_default();
    let all = parse_proxy(&first(["ALL_PROXY", "all_proxy"]));
    let proxy = match base.scheme() {
        "http" => parse_proxy(&first(["HTTP_PROXY", "http_proxy"])).or(all),
        "https" => parse_proxy(&first(["HTTPS_PROXY", "https_proxy"])).or(all),
        _ => None,
    }?;
    let host = base.host_str()?;
    if no_proxy_contains(&first(["NO_PROXY", "no_proxy"]), host) {
        return None;
    }
    Some(proxy)
}

/// hyper-util's `parse_env_uri`: `None` for a value that is not a proxy.
fn parse_proxy(value: &str) -> Option<EnvProxy> {
    let uri = value.parse::<Uri>().ok()?;
    let scheme = match uri.scheme() {
        None => Scheme::HTTP,
        Some(s) if *s == Scheme::HTTP || *s == Scheme::HTTPS => s.clone(),
        Some(s) if matches!(s.as_str(), "socks4" | "socks4a" | "socks5" | "socks5h") => {
            uri.authority()?;
            return Some(EnvProxy::Socks);
        }
        Some(_) => return None,
    };
    let authority = uri.authority()?;
    Some(EnvProxy::Url(format!("{scheme}://{authority}")))
}

/// hyper-util's `NoProxy`: the list splits at commas, each entry trimmed. An entry is
/// an IP network (`10.0.0.0/8`), an IP address, or else a domain name. An IP host
/// (brackets stripped) is checked only against the addresses and networks, any other
/// host only against the domains. A domain matches itself and its subdomains, case
/// ignored; a leading dot changes nothing; `*` matches every domain name, never an IP
/// address. A bracketed entry (`[::1]`) is a domain and never matches.
fn no_proxy_contains(list: &str, host: &str) -> bool {
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    let entries = list.split(',').map(str::trim);
    match host.parse::<IpAddr>() {
        Ok(ip) => entries
            .filter_map(ip_entry)
            .any(|(net, bits)| in_block(ip, net, bits)),
        Err(_) => entries
            .filter(|entry| !entry.is_empty() && ip_entry(entry).is_none())
            .any(|entry| domain_matches(entry, host)),
    }
}

/// An address or network entry as `(address, prefix length)`; an address alone is the
/// whole length.
fn ip_entry(entry: &str) -> Option<(IpAddr, u8)> {
    let full = |ip: &IpAddr| if ip.is_ipv4() { 32 } else { 128 };
    match entry.split_once('/') {
        Some((net, bits)) => {
            let net = net.parse::<IpAddr>().ok()?;
            // As ipnet reads a prefix: ASCII digits only (no sign), at most as many as
            // the longest prefix has, so `+8` and `008` are not prefixes.
            let digits = if net.is_ipv4() { 2 } else { 3 };
            if bits.is_empty() || bits.len() > digits || !bits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let bits = bits.parse::<u8>().ok().filter(|bits| *bits <= full(&net))?;
            Some((net, bits))
        }
        None => entry.parse::<IpAddr>().ok().map(|ip| (ip, full(&ip))),
    }
}

/// hyper-util's `DomainMatcher::contains`, for one entry.
fn domain_matches(entry: &str, domain: &str) -> bool {
    if entry.eq_ignore_ascii_case(domain)
        || entry
            .strip_prefix('.')
            .is_some_and(|rest| rest.eq_ignore_ascii_case(domain))
    {
        return true;
    }
    let Some(start) = domain.len().checked_sub(entry.len()) else {
        return entry == "*";
    };
    if domain
        .get(start..)
        .is_some_and(|tail| tail.eq_ignore_ascii_case(entry))
    {
        // A subdomain: the entry starts with a dot, or a dot comes before it.
        return entry.starts_with('.')
            || start
                .checked_sub(1)
                .and_then(|dot| domain.as_bytes().get(dot))
                == Some(&b'.');
    }
    entry == "*"
}

fn in_block(ip: IpAddr, net: IpAddr, bits: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(ip), IpAddr::V4(net)) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0);
            u32::from(ip) & mask == u32::from(net) & mask
        }
        (IpAddr::V6(ip), IpAddr::V6(net)) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(bits)).unwrap_or(0);
            u128::from(ip) & mask == u128::from(net) & mask
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use hyper_util::client::proxy::matcher::Matcher;

    use super::*;

    fn proxy(base: &str, env: &[(&str, &str)]) -> Option<String> {
        let base = Url::parse(base).unwrap();
        let cgi = env.iter().any(|(n, _)| *n == "REQUEST_METHOD");
        proxy_for(&base, cgi, |name| {
            env.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| (*v).to_owned())
        })
        .map(|proxy| match proxy {
            EnvProxy::Url(url) => url,
            EnvProxy::Socks => "SOCKS".to_owned(),
        })
    }

    const ALL: [(&str, &str); 3] = [
        ("HTTPS_PROXY", "http://s:1"),
        ("HTTP_PROXY", "http://h:1"),
        ("ALL_PROXY", "http://a:1"),
    ];

    // From hyper-util's `Builder::build` and `Matcher::intercept`.
    #[test]
    fn the_variable_follows_the_scheme_of_the_base_url() {
        assert_eq!(
            proxy("https://api.monobank.ua", &ALL).as_deref(),
            Some("http://s:1")
        );
        assert_eq!(
            proxy("http://127.0.0.1:8080", &ALL).as_deref(),
            Some("http://h:1")
        );
        assert_eq!(proxy("https://x.ua", &[("HTTP_PROXY", "http://h:1")]), None);
        assert_eq!(proxy("http://x.ua", &[("HTTPS_PROXY", "http://s:1")]), None);
        assert_eq!(proxy("https://x.ua", &[]), None);
        let env = [("HTTP_PROXY", "http://h:1"), ("ALL_PROXY", "http://a:1")];
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://a:1"));
    }

    // `get_first_env`: the first name that is set wins, empty or not.
    #[test]
    fn the_first_name_set_wins_even_when_empty() {
        let env = [
            ("https_proxy", "http://low:1"),
            ("HTTPS_PROXY", "http://up:1"),
        ];
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://up:1"));
        let env = [("https_proxy", "http://low:1")];
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://low:1"));
        // An empty HTTPS_PROXY hides https_proxy, and does not parse: ALL_PROXY, or
        // direct.
        let env = [("HTTPS_PROXY", ""), ("https_proxy", "http://low:1")];
        assert_eq!(proxy("https://x.ua", &env), None);
        let env = [
            ("HTTPS_PROXY", ""),
            ("https_proxy", "http://low:1"),
            ("ALL_PROXY", "http://a:1"),
        ];
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://a:1"));
        let env = [("ALL_PROXY", ""), ("all_proxy", "http://a:2")];
        assert_eq!(proxy("https://x.ua", &env), None);
        // The same for NO_PROXY: an empty one hides no_proxy.
        let env = [
            ("ALL_PROXY", "http://a:1"),
            ("NO_PROXY", ""),
            ("no_proxy", "x.ua"),
        ];
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://a:1"));
        let env = [("ALL_PROXY", "http://a:1"), ("no_proxy", "x.ua")];
        assert_eq!(proxy("https://x.ua", &env), None);
    }

    // `parse_env_uri` returns `None`, and `build` falls back with `or(all)`.
    #[test]
    fn a_value_that_is_not_a_proxy_falls_back_to_all_proxy() {
        for bad in [" ", "ftp://p:21", "/just/a/path", "http://", "SOCKS5://p:1"] {
            let env = [("HTTPS_PROXY", bad), ("ALL_PROXY", "http://a:1")];
            assert_eq!(
                proxy("https://x.ua", &env).as_deref(),
                Some("http://a:1"),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_value_with_no_scheme_is_http() {
        let env = [("HTTPS_PROXY", "y.ep"), ("HTTP_PROXY", "127.0.0.1:8887")];
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://y.ep"));
        assert_eq!(
            proxy("http://x.ua", &env).as_deref(),
            Some("http://127.0.0.1:8887")
        );
        // `Url::parse` would read `proxy` as the scheme here.
        let env = [("ALL_PROXY", "proxy:3128")];
        assert_eq!(
            proxy("https://x.ua", &env).as_deref(),
            Some("http://proxy:3128")
        );
        // Kept as it is: ureq refuses this one (the password is not UTF-8 once
        // decoded), and the client then connects directly, with a warning.
        let env = [("HTTPS_PROXY", "http://u:%FF@proxy:3128")];
        assert_eq!(
            proxy("https://x.ua", &env).as_deref(),
            Some("http://u:%FF@proxy:3128")
        );
        let env = [("ALL_PROXY", "Aladdin:opensesame@y.ep")];
        assert_eq!(
            proxy("https://x.ua", &env).as_deref(),
            Some("http://Aladdin:opensesame@y.ep")
        );
    }

    #[test]
    fn only_the_scheme_and_authority_are_kept() {
        let env = [("ALL_PROXY", "HTTPS://user:p%40ss@y.ep:8443/some/path?q=1")];
        assert_eq!(
            proxy("https://x.ua", &env).as_deref(),
            Some("https://user:p%40ss@y.ep:8443")
        );
    }

    // ureq accepts SOCKS and then panics on every request without its `socks-proxy`
    // feature. hyper-util takes a SOCKS value as set, so ALL_PROXY is not read.
    #[test]
    fn a_socks_proxy_is_told_apart() {
        for socks in [
            "socks5://127.0.0.1:1080",
            "socks5h://u:p@h:1",
            "socks4://h:1",
            "socks4a://h:1",
        ] {
            assert_eq!(
                proxy("https://x.ua", &[("ALL_PROXY", socks)]).as_deref(),
                Some("SOCKS"),
                "{socks}"
            );
            let bypass = [("ALL_PROXY", socks), ("NO_PROXY", "x.ua")];
            assert_eq!(proxy("https://x.ua", &bypass), None, "{socks}");
            let env = [("HTTPS_PROXY", socks), ("ALL_PROXY", "http://a:1")];
            assert_eq!(
                proxy("https://x.ua", &env).as_deref(),
                Some("SOCKS"),
                "{socks}"
            );
        }
        let env = [
            ("HTTPS_PROXY", "socks5://h:1"),
            ("HTTP_PROXY", "http://h:1"),
        ];
        assert_eq!(proxy("http://x.ua", &env).as_deref(), Some("http://h:1"));
    }

    // `build` returns an empty matcher when `is_cgi`.
    #[test]
    fn a_cgi_script_uses_no_proxy_from_the_environment() {
        let mut env = ALL.to_vec();
        env.push(("REQUEST_METHOD", "GET"));
        assert_eq!(proxy("http://x.ua", &env), None);
        assert_eq!(proxy("https://x.ua", &env), None);
        let env = [("REQUEST_METHOD", ""), ("ALL_PROXY", "http://a:1")];
        assert_eq!(proxy("https://x.ua", &env), None);
    }

    fn bypassed(list: &str, base: &str) -> bool {
        let env = [("ALL_PROXY", "http://a:1"), ("NO_PROXY", list)];
        proxy(base, &env).is_none()
    }

    // hyper-util's `test_domain_matcher`, `test_no_proxy_wildcard` and
    // `test_no_proxy_ip_ranges`, and what `NoProxy::contains` implies for `*` and
    // brackets.
    #[test]
    fn no_proxy_by_domain() {
        for host in [
            "foo.bar",
            "FOO.BAR",
            "www.foo.bar",
            "bar.foo",
            "www.bar.foo",
        ] {
            assert!(
                bypassed(".foo.bar, bar.foo", &format!("https://{host}")),
                "{host}"
            );
        }
        for host in ["notfoo.bar", "notbar.foo", "hyper.rs"] {
            assert!(
                !bypassed(".foo.bar, bar.foo", &format!("https://{host}")),
                "{host}"
            );
        }
        assert!(bypassed(
            " other.ua , ,MONOBANK.UA ",
            "https://api.monobank.ua"
        ));
        assert!(!bypassed("api.monobank.ua", "https://monobank.ua"));
        assert!(!bypassed("", "https://api.monobank.ua"));
        // A trailing dot is not stripped.
        assert!(!bypassed("monobank.ua", "https://api.monobank.ua."));
        assert!(bypassed("*", "https://any.where"));
        assert!(bypassed("other.ua,*", "https://any.where"));
        assert!(!bypassed("*", "http://127.0.0.1"));
        assert!(!bypassed("*", "http://[::1]"));
    }

    #[test]
    fn no_proxy_by_address() {
        let list = ".foo.bar, bar.baz,10.42.1.1/24,::1,10.124.7.8,2001::/17";
        for host in [
            "10.42.1.100",
            "[::1]",
            "[2001:db8:a0b:12f0::1]",
            "10.124.7.8",
        ] {
            assert!(bypassed(list, &format!("http://{host}")), "{host}");
        }
        for host in [
            "10.43.1.1",
            "10.124.7.7",
            "[ffff:db8:a0b:12f0::1]",
            "[2005:db8:a0b:12f0::1]",
        ] {
            assert!(!bypassed(list, &format!("http://{host}")), "{host}");
        }
        assert!(bypassed("0.0.0.0/0", "http://10.1.2.3"));
        assert!(!bypassed("10.0.0.0/33", "http://10.1.2.3"));
        assert!(!bypassed("[::1]", "http://[::1]:8080"));
        assert!(!bypassed("127.0.0.1", "http://[::1]"));
        assert!(!bypassed("127.0.0.0/8", "http://localhost"));
    }

    /// What hyper-util itself chooses for `base`, from the values of the variables
    /// (its builder takes an unset variable as empty), with "SOCKS" for a SOCKS proxy.
    fn hyper_util(base: &str, all: &str, http: &str, https: &str, no: &str) -> Option<String> {
        let matcher = Matcher::builder()
            .all(all)
            .http(http)
            .https(https)
            .no(no)
            .build();
        let uri = matcher.intercept(&base.parse().unwrap())?.uri().clone();
        if uri.scheme_str().is_some_and(|s| s.starts_with("socks")) {
            return Some("SOCKS".to_owned());
        }
        Some(format!("{}://{}", uri.scheme()?, uri.authority()?))
    }

    // Every combination of a few values, against hyper-util. Its `Intercept::uri`
    // drops the user name and password (they go to `basic_auth`), so these values
    // have none; `only_the_scheme_and_authority_are_kept` covers them.
    #[test]
    fn the_same_choice_as_hyper_util() {
        let values = [
            "",
            " ",
            "http://p:1",
            "https://q:2",
            "r:3",
            "socks5://s:4",
            "ftp://t:5",
            "/x",
        ];
        let lists = [
            "",
            "*",
            "x.ua",
            ".monobank.ua",
            "10.0.0.0/8",
            "[::1]",
            "::1",
            "127.0.0.1, other",
            "10.0.0.0/+8",
            "10.0.0.0/008",
            "::/0128",
            "::/+0",
            "0.0.0.0/08",
            "::/00",
        ];
        let bases = [
            "https://api.monobank.ua",
            "http://x.ua:8080",
            "http://10.2.3.4",
            "http://[::1]:8080",
            "https://127.0.0.1",
        ];
        for base in bases {
            for all in values {
                for http in values {
                    for https in values {
                        for no in lists {
                            let env = [
                                ("ALL_PROXY", all),
                                ("HTTP_PROXY", http),
                                ("HTTPS_PROXY", https),
                                ("NO_PROXY", no),
                            ];
                            assert_eq!(
                                proxy(base, &env),
                                hyper_util(base, all, http, https, no),
                                "{base} {env:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}

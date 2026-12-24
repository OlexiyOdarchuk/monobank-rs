//! The proxy of the environment for the blocking client, chosen by the rules reqwest
//! (through hyper-util) applies for the async one, so the two clients agree.
//!
//! ureq's own `Proxy::try_from_env` takes the first of `ALL_PROXY`, `HTTPS_PROXY` and
//! `HTTP_PROXY` whatever the scheme, and reads `HTTP_PROXY` in a CGI script, where a
//! request header (`Proxy:`) can set it. Pure: the variables come in as a function.

use std::net::IpAddr;

use url::{Host, Url};

/// The proxy URL for requests to `base`, read with `var` (`std::env::var` in the
/// client), or `None` for a direct connection:
///
/// - `https`: `HTTPS_PROXY`, else `ALL_PROXY`; `http`: `HTTP_PROXY`, else `ALL_PROXY`.
///   Each name upper case first, then lower case; an empty value counts as unset.
/// - In a CGI script (`REQUEST_METHOD` is set) `HTTP_PROXY` is not read: a client's
///   `Proxy:` header arrives there as that variable.
/// - `NO_PROXY` (else `no_proxy`) that matches the host means no proxy: `*`; an IP
///   address or a CIDR block; a domain, which matches itself and its subdomains (a
///   leading dot changes nothing).
pub(crate) fn proxy_for(base: &Url, var: impl Fn(&str) -> Option<String>) -> Option<String> {
    let first = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| var(name).filter(|value| !value.trim().is_empty()))
    };
    let own = match base.scheme() {
        "https" => first(&["HTTPS_PROXY", "https_proxy"]),
        "http" if var("REQUEST_METHOD").is_none() => first(&["HTTP_PROXY", "http_proxy"]),
        _ => None,
    };
    let proxy = own.or_else(|| first(&["ALL_PROXY", "all_proxy"]))?;
    let bypass = first(&["NO_PROXY", "no_proxy"]);
    match (bypass, base.host()) {
        (Some(list), Some(host)) if no_proxy_matches(&list, &host) => None,
        _ => Some(proxy),
    }
}

fn no_proxy_matches(list: &str, host: &Host<&str>) -> bool {
    list.split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .any(|entry| entry_matches(entry, host))
}

fn entry_matches(entry: &str, host: &Host<&str>) -> bool {
    if entry == "*" {
        return true;
    }
    let ip = match host {
        Host::Domain(domain) => return domain_matches(entry, domain),
        Host::Ipv4(ip) => IpAddr::V4(*ip),
        Host::Ipv6(ip) => IpAddr::V6(*ip),
    };
    let entry = entry.trim_start_matches('[').trim_end_matches(']');
    match entry.split_once('/') {
        None => entry.parse::<IpAddr>().is_ok_and(|e| e == ip),
        Some((net, bits)) => match (net.parse::<IpAddr>(), bits.parse::<u8>()) {
            (Ok(net), Ok(bits)) => in_block(ip, net, bits),
            _ => false,
        },
    }
}

/// `example.com` and `.example.com` both match `example.com` and `api.example.com`,
/// never `badexample.com`.
fn domain_matches(entry: &str, domain: &str) -> bool {
    let entry = entry.trim_start_matches('.').to_ascii_lowercase();
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    domain == entry
        || domain
            .strip_suffix(entry.as_str())
            .is_some_and(|rest| rest.ends_with('.'))
}

fn in_block(ip: IpAddr, net: IpAddr, bits: u8) -> bool {
    match (ip, net) {
        (IpAddr::V4(ip), IpAddr::V4(net)) if bits <= 32 => {
            let mask = u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0);
            u32::from(ip) & mask == u32::from(net) & mask
        }
        (IpAddr::V6(ip), IpAddr::V6(net)) if bits <= 128 => {
            let mask = u128::MAX.checked_shl(128 - u32::from(bits)).unwrap_or(0);
            u128::from(ip) & mask == u128::from(net) & mask
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxy(base: &str, env: &[(&str, &str)]) -> Option<String> {
        let base = Url::parse(base).unwrap();
        proxy_for(&base, |name| {
            env.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| (*v).to_owned())
        })
    }

    const ALL: [(&str, &str); 3] = [
        ("HTTPS_PROXY", "http://s:1"),
        ("HTTP_PROXY", "http://h:1"),
        ("ALL_PROXY", "http://a:1"),
    ];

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
        // The other scheme's variable is never taken.
        assert_eq!(proxy("https://x.ua", &[("HTTP_PROXY", "http://h:1")]), None);
        assert_eq!(proxy("http://x.ua", &[("HTTPS_PROXY", "http://s:1")]), None);
        assert_eq!(proxy("https://x.ua", &[]), None);
    }

    #[test]
    fn all_proxy_is_the_fallback() {
        let env = [("HTTP_PROXY", "http://h:1"), ("ALL_PROXY", "http://a:1")];
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://a:1"));
        let env = [("all_proxy", "http://a:2")];
        assert_eq!(proxy("http://x.ua", &env).as_deref(), Some("http://a:2"));
    }

    #[test]
    fn upper_case_comes_first_and_empty_counts_as_unset() {
        let env = [
            ("https_proxy", "http://low:1"),
            ("HTTPS_PROXY", "http://up:1"),
        ];
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://up:1"));
        let env = [("https_proxy", "http://low:1")];
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://low:1"));
        let env = [
            ("HTTPS_PROXY", ""),
            ("https_proxy", " "),
            ("ALL_PROXY", "http://a:1"),
        ];
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://a:1"));
    }

    #[test]
    fn a_cgi_script_ignores_http_proxy() {
        let mut env = ALL.to_vec();
        env.push(("REQUEST_METHOD", "GET"));
        env.push(("http_proxy", "http://low:1"));
        assert_eq!(proxy("http://x.ua", &env).as_deref(), Some("http://a:1"));
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://s:1"));
        let env = [("REQUEST_METHOD", ""), ("HTTP_PROXY", "http://h:1")];
        assert_eq!(proxy("http://x.ua", &env), None);
    }

    #[test]
    fn no_proxy_by_domain() {
        let with = |list: &'static str, base: &str| {
            let mut env = ALL.to_vec();
            env.push(("NO_PROXY", list));
            proxy(base, &env).is_none()
        };
        assert!(with("*", "https://api.monobank.ua"));
        assert!(with("monobank.ua", "https://api.monobank.ua"));
        assert!(with("monobank.ua", "https://monobank.ua"));
        assert!(with(".monobank.ua", "https://api.monobank.ua"));
        assert!(with(".monobank.ua", "https://monobank.ua"));
        assert!(with("MONOBANK.UA", "https://api.monobank.ua"));
        assert!(with(" other.ua , ,monobank.ua ", "https://api.monobank.ua"));
        assert!(!with("monobank.ua", "https://notmonobank.ua"));
        assert!(!with("api.monobank.ua", "https://monobank.ua"));
        assert!(!with("other.ua", "https://api.monobank.ua"));
        assert!(!with("", "https://api.monobank.ua"));
    }

    #[test]
    fn no_proxy_by_address() {
        let with = |list: &'static str, base: &str| {
            let mut env = ALL.to_vec();
            env.push(("NO_PROXY", list));
            proxy(base, &env).is_none()
        };
        assert!(with("127.0.0.1", "http://127.0.0.1:8080"));
        assert!(with("10.0.0.0/8", "http://10.1.2.3"));
        assert!(with("0.0.0.0/0", "http://10.1.2.3"));
        assert!(!with("10.0.0.0/8", "http://11.1.2.3"));
        assert!(!with("10.0.0.0/33", "http://10.1.2.3"));
        assert!(with("::1", "http://[::1]:8080"));
        assert!(with("[::1]", "http://[::1]:8080"));
        assert!(with("fe80::/10", "http://[fe80::1]"));
        assert!(!with("fe80::/10", "http://[fec0::1]"));
        assert!(!with("127.0.0.1", "http://[::1]"));
        assert!(!with("127.0.0.0/8", "http://localhost"));
    }

    #[test]
    fn lower_case_no_proxy_counts_when_upper_case_is_unset() {
        let mut env = ALL.to_vec();
        env.push(("no_proxy", "x.ua"));
        assert_eq!(proxy("https://x.ua", &env), None);
        env.push(("NO_PROXY", "y.ua"));
        assert_eq!(proxy("https://x.ua", &env).as_deref(), Some("http://s:1"));
    }
}

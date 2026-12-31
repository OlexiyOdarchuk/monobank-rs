//! The addresses go-monobank-sdk's relay is tested with (its commit `1514d137`:
//! `internal/webhookurltest` and `webhook/relay/address_as_written_test.go`), so that the
//! two relays take and refuse the same ones. Three rows are left out: they are not UTF-8,
//! which a `&str` always is.

use super::super::super::TargetUrl;
use super::super::super::address::{UrlRefusal, check_target_url};
use super::*;

/// `(url, whether the rule is about the path)`.
const READ_AS_ANOTHER: &[(&str, bool)] = &[
    ("https://exam\u{200b}ple.com/s3cret", false),
    ("https://exam\u{ad}ple.com/s3cret", false),
    ("https://exam\u{2060}ple.com/s3cret", false),
    ("https://\u{feff}example.com/s3cret", false),
    ("https://example.com\u{feff}/s3cret", false),
    ("https://example.com\u{200e}:8443/s3cret", false),
    ("https://при\u{200d}клад.укр/s3cret", false),
    ("https://exam\u{e0061}ple.com/s3cret", false),
    ("https://exam\u{fe0f}ple.com/s3cret", false),
    ("https://exam\u{180b}ple.com/s3cret", false),
    ("https://exam\u{e0100}ple.com/s3cret", false),
    ("https://exam\u{34f}ple.com/s3cret", false),
    ("https://exam\u{3164}ple.com/s3cret", false),
    ("https://\u{24d4}xample.com/s3cret", false),
    ("https://\u{2460}.example.com/s3cret", false),
    ("https://example\u{b2}.com/s3cret", false),
    ("https://example\u{2163}.com/s3cret", false),
    ("https://example\u{2024}com/s3cret", false),
    ("https://example.com\u{2044}a.example/s3cret", false),
    ("https://a\u{ff65}b.example/s3cret", false),
    ("https://a\u{2160}.example/s3cret", false),
    ("https://\u{1f4b3}.example.com/s3cret", false),
    ("https://exam\u{fffd}ple.com/s3cret", false),
    ("https://example\u{3002}com/s3cret", false),
    ("https://example\u{ff0e}com/s3cret", false),
    ("https://example\u{ff61}com/s3cret", false),
    ("https://example.com\u{3002}/s3cret", false),
    ("https://\u{ff45}xample.com/s3cret", false),
    ("https://\u{ff11}.2.3.4/s3cret", false),
    ("https://a\u{ff01}.com/s3cret", false),
    ("https://a\u{ff5e}.com/s3cret", false),
    ("https://127.0.0.\u{1d7cf}/s3cret", false),
    ("https://a\u{1d7ce}.com/s3cret", false),
    ("https://a\u{1d7ff}.com/s3cret", false),
    ("https://127.0.0.\u{1fbf0}/s3cret", false),
    ("https://127.0.0.\u{1fbf9}/s3cret", false),
    ("https://%65xample.com/s3cret", false),
    ("https://exam%E2%80%8Bple.com/s3cret", false),
    ("https://%D0%B0.com/s3cret", false),
    ("https://[fe80::1%25eth0]/s3cret", false),
    ("https://127.1/s3cret", false),
    ("https://2130706433/s3cret", false),
    ("https://0x7f000001/s3cret", false),
    ("https://127.0.0.0X1/s3cret", false),
    ("https://127.0x/s3cret", false),
    ("https://example.com/a/../s3cret", true),
    ("https://example.com/../s3cret", true),
    ("https://example.com/s3cret/..", true),
    ("https://example.com/s3cret/..?a=b", true),
    ("https://example.com/./s3cret", true),
    ("https://example.com/s3cret/.", true),
    ("https://example.com/%2e/s3cret", true),
    ("https://example.com/a/%2E%2E/s3cret", true),
    ("https://example.com/a/%2e%2E/s3cret", true),
    ("https://example.com/a/.%2e/s3cret", true),
    ("https://example.com/s3cret/%2E.", true),
    ("https://example.com\\a.example/s3cret", false),
    ("https:\\\\example.com/s3cret", false),
    ("https://example.com/a\\..\\s3cret", true),
    ("https://example.com/s3cret?a=\\", true),
    ("https://localhost/a/../s3cret", true),
    ("https://a\u{661}\u{662}.example/s3cret", false),
    ("https://\u{660}.example/s3cret", false),
    ("https://\u{669}.example/s3cret", false),
    ("https://a\u{10d30}.example/s3cret", false),
    ("https://a\u{7c1}.example/s3cret", false),
    ("https://ab\u{5d3}\u{5d5}.example/s3cret", false),
    ("https://\u{5d3}\u{5d5}ab.example/s3cret", false),
    ("https://example.\u{5d3}b:8443/s3cret", false),
    ("https://\u{628}\u{438}.example/s3cret", false),
    ("https://1\u{5d3}.example/s3cret", false),
    ("https://-\u{628}.example/s3cret", false),
    ("https://\u{5bc}\u{5d3}.example/s3cret", false),
];

const AS_WRITTEN: &[&str] = &[
    "HTTPS://Example.COM/S3cret",
    "https://example.com:443/s3cret",
    "https://example.com./s3cret",
    "https://example.com/v1.2/a..b/s3cret",
    "https://example.com/.../s3cret",
    "https://example.com/.well-known/..a/b../s3cret",
    "https://example.com/v1%2e2/s3cret",
    "https://example.com/%252e%252e/s3cret",
    "https://example.com/s3cret?a=/../b",
    "https://example.com//a//s3cret",
    "https://xn--strae-oqa.example/s3cret",
    "https://xn--ls8h.example/s3cret",
    "https://0x7f.example.com/s3cret",
    "https://example.0xyz/s3cret",
];

const AS_WRITTEN_IN_CODE: &[&str] = &[
    "https://приклад.укр/s3cret",
    "https://Приклад.УКР/s3cret",
    "https://हिन्दी.भारत/s3cret",
    "https://ที่นี่.ไทย/s3cret",
    "https://น\u{e49}\u{e33}.ไทย/s3cret",
    "https://ນ\u{ec9}\u{eb3}.ລາວ/s3cret",
    "https://и\u{306}од.укр/s3cret",
    "https://cafe\u{301}.example/s3cret",
    "https://ア\u{30fb}イ.example/s3cret",
    "https://二\u{3007}.example/s3cret",
    "https://col\u{b7}lega.example/s3cret",
    "https://a\u{967}\u{968}.example/s3cret",
    "https://\u{627}\u{661}\u{662}.example/s3cret",
    "https://\u{5d3}\u{5d5}\u{5d2}\u{5de}\u{5d4}.example:8443/s3cret",
    "https://example.\u{5d3}\u{5d5}\u{5d2}\u{5de}\u{5d4}/s3cret",
    "https://\u{5d3}\u{5d5}12\u{5d2}.example/s3cret",
    "https://\u{628}\u{646}12.example/s3cret",
    "https://\u{5d3}\u{5d5}-\u{5d2}.example/s3cret",
    "https://\u{5d3}\u{5bc}\u{5d5}.example/s3cret",
    "https://\u{628}\u{64e}.example/s3cret",
    "https://\u{628}\u{640}\u{646}.example/s3cret",
    "https://\u{7c1}\u{7ca}.example/s3cret",
    "https://a\u{6f1}\u{6f2}.example/s3cret",
    "https://\u{6f1}\u{6f2}.example/s3cret",
    "https://例え.中国/s3cret",
    "https://example.com/a\u{200b}\u{ff0e}\u{fe0f}\u{24d4}/s3cret",
];

fn build(ingress: &str) -> Result<(), String> {
    RelayApi::new(ingress)
        .build_with(None, Arc::new(|| 0))
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// All the rows an answer differs in, not the first one.
fn none(wrong: &[String]) {
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_target_that_may_be_read_as_another_address_is_refused() {
    let check = |url: &str| check_target_url(url, "https://relay.example/hook", true);
    let mut wrong = Vec::new();
    for &(url, path) in READ_AS_ANOTHER {
        let got = check(url);
        let ok = match &got {
            Ok(()) => false,
            Err(UrlRefusal::Bad(text)) => {
                (path || url.contains(['%', '\\'])) && !text.contains("s3cret")
            }
            Err(UrlRefusal::Forbidden(_)) => !path,
        };
        if !ok {
            wrong.push(format!("{url:?}: {got:?}"));
        }
    }
    for url in AS_WRITTEN {
        if let Err(refusal) = check(url) {
            wrong.push(format!("{url:?}: {refusal:?}"));
        }
    }
    none(&wrong);
}

#[test]
fn an_address_in_code_that_may_be_read_as_another_is_refused() {
    let mut wrong = Vec::new();
    for (https, _) in READ_AS_ANOTHER {
        for url in [(*https).to_owned(), https.replacen("https:", "http:", 1)] {
            let target = TargetUrl::parse(&url, true).map(|_| ());
            let target = target.map_err(|error| error.to_string());
            for (what, got) in [("target", target), ("ingress", build(&url))] {
                if got
                    .as_ref()
                    .err()
                    .is_none_or(|error| error.contains("s3cret"))
                {
                    wrong.push(format!("{what} {url:?}: {got:?}"));
                }
            }
        }
    }
    for url in AS_WRITTEN.iter().chain(AS_WRITTEN_IN_CODE) {
        if let Err(error) = TargetUrl::parse(url, false) {
            wrong.push(format!("target {url:?}: {error}"));
        }
    }
    for url in AS_WRITTEN {
        if let Err(error) = build(url) {
            wrong.push(format!("ingress {url:?}: {error}"));
        }
    }
    none(&wrong);
    // The error names the rule.
    for &(url, path) in READ_AS_ANOTHER {
        let error = build(url).unwrap_err();
        let rule = if path { " must not have " } else { ": " };
        assert!(error.contains(&format!("the ingress URL{rule}")), "{error}");
    }
}

/// Which address or port it is does not matter, only how it is written.
#[test]
fn the_host_and_the_port_of_the_ingress_are_written_as_for_targets() {
    const ASCII: &str = "the host must be ASCII, a name in its xn-- form";
    const IPV6: &str = "the host must be an IPv6 address in canonical form";
    const NAME: &str = "the host must be a DNS name or an IP address in canonical form";
    const PORT: &str = "the port must be from 1 to 65535, without a leading zero";
    const NO_PORT: &str = "the port is empty";
    let mut wrong = Vec::new();
    for (url, rule) in [
        ("https://приклад.укр/s3cret", Some(ASCII)),
        ("http://приклад.укр/s3cret", Some(ASCII)),
        ("https://relay.bücher.example:8443/s3cret", Some(ASCII)),
        ("https://e\u{212a}ample.com/s3cret", Some(ASCII)),
        ("https://\u{130}ngress.example/s3cret", Some(ASCII)),
        ("https://[2606:4700:0:0::1111]/s3cret", Some(IPV6)),
        ("https://[2606:4700::0:1111]/s3cret", Some(IPV6)),
        ("http://[0:0:0:0:0:0:0:1]:8080/s3cret", Some(IPV6)),
        ("https://relay_1.example/s3cret", Some(NAME)),
        ("https://-relay.example/s3cret", Some(NAME)),
        ("https://relay.example:0443/s3cret", Some(PORT)),
        ("https://relay.example:08443/s3cret", Some(PORT)),
        ("http://10.0.0.1:080/s3cret", Some(PORT)),
        ("https://relay.example:/s3cret", Some(NO_PORT)),
        ("https://[2606:4700::1111]:/s3cret", Some(NO_PORT)),
        ("https://xn--80aikifvh.xn--j1amh/s3cret", None),
        ("https://relay.example/приклад/s3cret?a=укр", None),
        ("https://[2606:4700::1111]/s3cret", None),
        ("https://[2606:4700::ABCD]:8443/s3cret", None),
        ("https://relay.example./s3cret", None),
        ("HTTPS://Relay.EXAMPLE/s3cret", None),
        ("http://relay.example:80/s3cret", None),
        ("https://relay.example:1/s3cret", None),
        ("https://relay.example:1024/s3cret", None),
        ("https://relay.example:65535/s3cret", None),
        ("http://localhost:8080/s3cret", None),
        ("http://127.0.0.1:8080/s3cret", None),
        ("http://[::1]:8080/s3cret", None),
        ("http://10.1.2.3/s3cret", None),
        ("http://192.168.0.1/s3cret", None),
        ("https://[fd00::1]/s3cret", None),
        // Not in go-monobank-sdk's table; its rule refuses it.
        ("https://relay.example:0/s3cret", Some(PORT)),
    ] {
        let got = build(url);
        let ok = match (&got, rule) {
            (Ok(()), None) => true,
            (Err(error), Some(rule)) => {
                error.contains(&format!("the ingress URL: {rule}")) && !error.contains("s3cret")
            }
            _ => false,
        };
        if !ok {
            wrong.push(format!("{url:?}: {got:?}"));
        }
    }
    none(&wrong);
}

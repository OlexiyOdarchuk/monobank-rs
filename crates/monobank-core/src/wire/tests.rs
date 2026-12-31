//! Expected values come from RFC 9110 (method names, status classes, field names are
//! `token`s, field values are visible ASCII, space, tab and obs-text), RFC 9110's status
//! registry for the reason phrases (the `http` crate's table, which the old `Display` of
//! the SDK printed), and the WHATWG URL standard's `application/x-www-form-urlencoded`
//! serializer, which the `url` crate implements and the SDK used before.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::*;

#[test]
fn methods_print_their_wire_names() {
    let names: Vec<String> = [
        Method::GET,
        Method::HEAD,
        Method::POST,
        Method::PUT,
        Method::DELETE,
        Method::PATCH,
        Method::OPTIONS,
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    assert_eq!(
        names,
        ["GET", "HEAD", "POST", "PUT", "DELETE", "PATCH", "OPTIONS"]
    );
    assert_eq!(Method::POST.as_str(), "POST");
    assert_eq!(alloc::format!("{:?}", Method::DELETE), "DELETE");
    assert_ne!(Method::GET, Method::HEAD);
}

#[test]
fn status_codes_are_three_digits() {
    // As `http::StatusCode::from_u16`: a `Result`, 100 to 999.
    assert!(StatusCode::from_u16(99).is_err());
    assert_eq!(StatusCode::from_u16(100).ok(), Some(StatusCode::CONTINUE));
    assert_eq!(
        StatusCode::from_u16(999).map(StatusCode::as_u16).ok(),
        Some(999)
    );
    assert!(StatusCode::from_u16(1000).is_err());
    assert!(StatusCode::from_u16(0).is_err());
    assert_eq!(
        StatusCode::try_from(404u16).ok(),
        Some(StatusCode::NOT_FOUND)
    );
    assert!(StatusCode::try_from(42u16).is_err());
    assert_eq!(u16::from(StatusCode::CREATED), 201);
}

#[test]
fn status_as_str_is_the_three_digits() {
    assert_eq!(StatusCode::OK.as_str(), "200");
    assert_eq!(StatusCode::CONTINUE.as_str(), "100");
    assert_eq!(StatusCode::from_u16(999).unwrap().as_str(), "999");
    for code in 100u16..1000 {
        assert_eq!(
            StatusCode::from_u16(code).unwrap().as_str(),
            code.to_string()
        );
    }
}

#[test]
fn methods_compare_with_text() {
    assert_eq!(Method::GET, "GET");
    assert_eq!(Method::POST, *"POST");
    assert_ne!(Method::GET, "get");
    let name: &str = Method::DELETE.as_ref();
    assert_eq!(name, "DELETE");
}

#[test]
fn sensitivity_does_not_change_equality() {
    // As in `http`: the flag is about logging, not about the value.
    let plain = HeaderValue::from_static("t");
    let mut secret = HeaderValue::from_static("t");
    secret.set_sensitive(true);
    assert_eq!(plain, secret);
    let hash = |v: &HeaderValue| {
        use core::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        v.hash(&mut h);
        h.finish()
    };
    assert_eq!(hash(&plain), hash(&secret));
}

#[test]
fn status_classes() {
    let s = |n| StatusCode::from_u16(n).unwrap();
    assert!(s(200).is_success() && s(299).is_success() && !s(300).is_success());
    assert!(s(100).is_informational() && !s(200).is_informational());
    assert!(s(302).is_redirection() && !s(400).is_redirection());
    assert!(s(400).is_client_error() && s(499).is_client_error() && !s(500).is_client_error());
    assert!(s(500).is_server_error() && s(599).is_server_error() && !s(600).is_server_error());
}

#[test]
fn status_display_has_the_reason_phrase() {
    assert_eq!(StatusCode::OK.to_string(), "200 OK");
    assert_eq!(StatusCode::BAD_REQUEST.to_string(), "400 Bad Request");
    assert_eq!(
        StatusCode::TOO_MANY_REQUESTS.to_string(),
        "429 Too Many Requests"
    );
    assert_eq!(StatusCode::IM_A_TEAPOT.to_string(), "418 I'm a teapot");
    assert_eq!(
        StatusCode::from_u16(599).unwrap().to_string(),
        "599 <unknown status code>"
    );
    assert_eq!(alloc::format!("{:?}", StatusCode::NOT_FOUND), "404");
    assert_eq!(StatusCode::NOT_FOUND, 404);
    assert_eq!(404, StatusCode::NOT_FOUND);
    assert_eq!(
        StatusCode::GATEWAY_TIMEOUT.canonical_reason(),
        Some("Gateway Timeout")
    );
}

#[test]
fn header_values_from_text() {
    assert!(HeaderValue::from_str("a b\tc~!").is_ok());
    // `http::HeaderValue::from_str`: visible ASCII, space and tab only.
    for bad in ["a\nb", "a\rb", "a\0b", "a\u{7f}b", "Є"] {
        assert!(HeaderValue::from_str(bad).is_err(), "{bad:?}");
    }
    // Bytes above 127 are obs-text on the wire: an answer may carry them, and they are
    // kept, but not read back as text.
    let mut h = Headers::new();
    h.insert("x-name", String::from("Є"));
    assert!(h.check().is_ok());
    let v = h.get("x-name").unwrap();
    assert!(v.to_str().is_err());
    assert_eq!(v.as_bytes(), "Є".as_bytes());
    assert_eq!(HeaderValue::from(42u64).to_str().unwrap(), "42");
    assert_eq!(HeaderValue::from(-7i64).to_str().unwrap(), "-7");
    assert_eq!(HeaderValue::from_static("x"), "x");
}

#[test]
fn names_are_tokens_and_lowercased() {
    let mut h = Headers::new();
    h.insert("X-Request-Id", "1");
    assert_eq!(h.get("x-request-id").unwrap(), "1");
    assert_eq!(h.get("X-REQUEST-ID").unwrap(), "1");
    assert_eq!(h.iter().next().map(|(n, _)| n), Some("x-request-id"));
    assert!(h.check().is_ok());
    for bad in ["", "a b", "a:b", "a\nb", "Є", "a(b"] {
        let mut h = Headers::new();
        h.insert(String::from(bad), "1");
        assert!(h.check().is_err(), "{bad:?}");
        assert!(h.is_empty(), "{bad:?}");
    }
    let mut h = Headers::new();
    h.insert("!#$%&'*+-.^_`|~09az", "1");
    assert!(h.check().is_ok());
}

#[test]
fn a_bad_value_is_kept_out_and_reported() {
    let mut h = Headers::new();
    h.insert("x-a", "ok");
    h.insert("x-b", String::from("line\nbreak"));
    assert!(matches!(h.check(), Err(Error::InvalidRequest(_))));
    assert!(h.get("x-b").is_none());
    assert_eq!(h.len(), 1);
}

#[test]
fn insert_replaces_append_adds() {
    let mut h = Headers::new();
    h.insert("a", "1");
    h.append("A", "2");
    assert_eq!(h.get_all("a").count(), 2);
    assert_eq!(h.get("a").unwrap(), "1");
    h.insert("a", "3");
    assert_eq!(h.get_all("a").count(), 1);
    assert_eq!(h.get("a").unwrap(), "3");
    assert!(h.contains_key("A"));
    assert_eq!(h.remove("a").unwrap(), "3");
    assert!(!h.contains_key("a"));
    let mut h = Headers::new();
    h.insert("b", "1");
    assert!(h.entry_or_insert("b", "2"));
    assert!(!h.entry_or_insert("c", "3"));
    assert_eq!(h.get("b").unwrap(), "1");
    assert_eq!(h.get("c").unwrap(), "3");
}

#[test]
fn sensitive_values_stay_out_of_debug() {
    let mut h = Headers::new();
    let mut token = HeaderValue::from_str("secret-123").unwrap();
    token.set_sensitive(true);
    h.insert("x-token", token);
    h.insert("x-time", "100");
    let debug = alloc::format!("{h:?}");
    assert!(!debug.contains("secret-123"), "{debug}");
    assert!(
        debug.contains("Sensitive") && debug.contains("100"),
        "{debug}"
    );
    assert!(h.get("x-token").unwrap().is_sensitive());
}

#[test]
fn form_encoding_matches_whatwg() {
    let enc = |pairs: &[(&str, &str)]| {
        let mut out = String::new();
        form_urlencode(pairs.iter().copied(), &mut out);
        out
    };
    assert_eq!(enc(&[("a", "1 2"), ("b", "&")]), "a=1+2&b=%26");
    assert_eq!(enc(&[("x", "*-._~")]), "x=*-._%7E");
    assert_eq!(enc(&[("q", "Є+=/?#%")]), "q=%D0%84%2B%3D%2F%3F%23%25");
    assert_eq!(enc(&[("e", "")]), "e=");
    assert_eq!(enc(&[]), "");
}

#[cfg(feature = "std")]
mod against_http {
    //! The `http` crate is the reference the SDK used before: the same rules.

    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn value_rules_match_http(bytes in proptest::collection::vec(any::<u8>(), 0..8)) {
            let text = String::from_utf8_lossy(&bytes).into_owned();
            prop_assert_eq!(
                HeaderValue::from_str(&text).is_ok(),
                http::HeaderValue::from_str(&text).is_ok()
            );
            if let (Ok(ours), Ok(theirs)) =
                (HeaderValue::from_str(&text), http::HeaderValue::from_str(&text))
            {
                prop_assert_eq!(ours.to_str().is_ok(), theirs.to_str().is_ok());
            }
        }

        #[test]
        fn name_rules_match_http(name in "[ -~Є]{0,6}") {
            let mut h = Headers::new();
            h.insert(name.clone(), "v");
            let theirs = http::HeaderName::from_bytes(name.as_bytes());
            prop_assert_eq!(h.check().is_ok(), theirs.is_ok());
            if let Ok(theirs) = theirs {
                prop_assert_eq!(h.iter().next().map(|(n, _)| n), Some(theirs.as_str()));
            }
        }

        #[test]
        fn form_encoding_matches_url(a in ".{0,8}", b in ".{0,8}") {
            let mut ours = String::new();
            form_urlencode([("k", a.as_str()), ("l", b.as_str())].into_iter(), &mut ours);
            let theirs = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("k", &a)
                .append_pair("l", &b)
                .finish();
            prop_assert_eq!(ours, theirs);
        }

        #[test]
        fn status_display_matches_http(code in 100u16..1000) {
            let ours = StatusCode::from_u16(code).unwrap();
            let theirs = http::StatusCode::from_u16(code).unwrap();
            prop_assert_eq!(ours.to_string(), theirs.to_string());
            prop_assert_eq!(ours, theirs);
            prop_assert_eq!(StatusCode::from(theirs), ours);
            prop_assert_eq!(http::StatusCode::from(ours), theirs);
        }
    }

    #[test]
    fn conversions_to_and_from_http() {
        assert_eq!(Method::GET, http::Method::GET);
        assert_eq!(http::Method::from(Method::PATCH), http::Method::PATCH);
        assert_eq!(
            Method::try_from(&http::Method::DELETE).ok(),
            Some(Method::DELETE)
        );
        assert!(Method::try_from(&http::Method::from_bytes(b"BREW").unwrap()).is_err());

        let mut theirs = http::HeaderValue::from_static("s");
        theirs.set_sensitive(true);
        let mut h = Headers::new();
        h.insert(http::header::ACCEPT, theirs);
        assert!(h.get(http::header::ACCEPT).unwrap().is_sensitive());

        let mut map = http::HeaderMap::new();
        map.insert("trace-id", http::HeaderValue::from_static("t-1"));
        map.append("x-a", http::HeaderValue::from_static("1"));
        map.append("x-a", http::HeaderValue::from_static("2"));
        let h = Headers::from(&map);
        assert_eq!(h.get("Trace-Id").unwrap(), "t-1");
        assert_eq!(h.get_all("x-a").count(), 2);
        let back = http::HeaderMap::try_from(&h).unwrap();
        assert_eq!(back, map);
    }
}

#[test]
fn header_names_are_equal_whatever_their_case() {
    use std::hash::{BuildHasher as _, RandomState};
    let hasher = RandomState::new();
    let hash = |name: &HeaderName| hasher.hash_one(name);
    let name = HeaderName::from_static("X-Token");
    for same in ["x-token", "X-TOKEN"] {
        let same = HeaderName::from(String::from(same));
        assert_eq!(name, same);
        assert_eq!(hash(&name), hash(&same));
    }
    // Only letters have a case: `@` and a backquote differ by the same bit.
    for other in ["x-toke", "x-token2", "x_token"] {
        assert_ne!(name, HeaderName::from_static(other));
    }
    assert_ne!(HeaderName::from_static("@"), HeaderName::from_static("`"));
    // The name stays as it was given.
    assert_eq!(name.as_str(), "X-Token");
}

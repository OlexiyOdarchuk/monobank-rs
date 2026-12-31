//! The HTTP API of protocol `relay/1`. Expected values come from plans/webhook-relay.md
//! and the contract agreed with go-monobank-sdk (#231, its "HTTP API" docs), whose tests
//! these follow case by case.

mod addresses;
mod codes;
mod failing;
mod interop;
mod lock;
mod parity;

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::{HeaderMap, HeaderValue, Method, StatusCode};
use serde_json::{Value, json};
use tokio::time::Instant;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::super::deliver::tests::{Lines, line, lost};
use super::super::deliver::{Attempted, attempt, settle};
use super::super::notice::RefusedBy;
use super::body::read_key_fields;
use super::credentials::{
    ACCEPTED_FOR, BANK_CHECK_INTERVAL, CheckState, ClientAddr, FAILURE_LIMIT, FAILURE_WINDOW,
    FailureLimiter, IpNet, KNOWN_FOR, KnownTokens, MAX_BANK_WAIT, MAX_CHECK_CACHE,
    MAX_FAILURE_CLIENTS, MAX_KNOWN_TOKENS, Outcome, PROFILE_FOR, Profile, REFUSED_FOR,
    can_be_token, client_addr, client_id_of, client_key, status_outcome,
};
use super::keys::{KeyFields, KeyId, parse_key};
use super::state::{WriteError, Writer};
use super::{Api, RelayApi, Route, decode_path, serve};
use crate::client::Client;
use crate::client_info::ClientId;
use crate::webhook::relay::accounts::OwnerAccounts;
use crate::webhook::relay::{Direction, Filter, KeyError, KeyRequest, KeyUpdate};

const ADMIN: &str = "synthetic-admin-secret-0123456789abcdef";
const INGRESS: &str = "https://relay.example/mono/hook";
const SAMPLE_KEY: &str = "mrk_abcdefgh23_a-b_c-d_e-f_g-h_i-j_k-l_m-n_o-p_q-r_s-t_u-v";
const OWNER_TOKEN: &str = "owner-token";
/// 2100-01-01, a valid expiry for the tests' whole life.
const FUTURE: i64 = 4_102_444_800;

// ---------------------------------------------------------------- key grammar

#[test]
fn only_the_exact_key_grammar_is_a_key() {
    assert_eq!(SAMPLE_KEY.len(), 58);
    let id = |v: &str| parse_key(v.as_bytes()).map(|id| id.as_str().to_owned());
    assert_eq!(id(SAMPLE_KEY).as_deref(), Some("abcdefgh23"));
    let leading_underscore = format!("mrk_abcdefgh23__{}", "a".repeat(42));
    assert_eq!(id(&leading_underscore).as_deref(), Some("abcdefgh23"));
    let (head, tail) = SAMPLE_KEY.split_at(57);
    for refused in [
        String::new(),
        head.to_owned(),
        format!("{SAMPLE_KEY}a"),
        format!("mrx_{}", &SAMPLE_KEY[4..]),
        format!("MRK_{}", &SAMPLE_KEY[4..]),
        format!("{}-{}", &SAMPLE_KEY[..14], &SAMPLE_KEY[15..]),
        format!("mrk_ABCDEFGH23_{}", &SAMPLE_KEY[15..]),
        format!("mrk_abcdefgh01_{}", &SAMPLE_KEY[15..]),
        format!("{head}="),
        format!("{head}+"),
        format!("mrk_abcdefgh2_{}", &SAMPLE_KEY[14..]),
        format!("{}é", &SAMPLE_KEY[..56]),
    ] {
        assert_eq!(id(&refused), None, "{refused}");
    }
    assert_eq!(tail.len(), 1);
}

#[tokio::test]
async fn issued_keys_have_the_grammar_and_only_their_digest_is_kept() {
    let api = api(RelayApi::new(INGRESS).admin_secret(ADMIN.into()));
    for _ in 0..50 {
        let issued = api.keys.issue(KeyRequest::new("bot").into()).await.unwrap();
        let key = issued.key.expose_secret();
        let id = parse_key(key.as_bytes()).unwrap();
        assert_eq!(id, issued.info.id);
        assert!(!format!("{issued:?}").contains(&key[15..]));
    }
}

// ---------------------------------------------------------------- routes

#[test]
fn routes_and_their_methods() {
    assert_eq!(Route::read("/relay/v1/info"), Some(Route::Info));
    assert_eq!(Route::read("/relay/v1/whoami"), Some(Route::Whoami));
    assert_eq!(Route::read("/relay/v1/keys"), Some(Route::Keys));
    assert_eq!(
        Route::read("/relay/v1/keys/abcdefgh23"),
        Some(Route::Key("abcdefgh23"))
    );
    for none in [
        "/",
        "",
        "/relay/v1/nothing",
        "/relay/v1/keys/",
        "/relay/v1/keys/abcdefgh23/more",
        "/relay/v1/info/",
        "/relay/v1/keys//",
        "/relay/v2/info",
    ] {
        assert_eq!(Route::read(none), None, "{none}");
    }
    assert_eq!(Route::Keys.allow(), "GET, POST");
    assert_eq!(Route::Key("x").allow(), "PATCH, DELETE");
    assert!(!Route::Info.takes(&Method::HEAD));
    assert!(!Route::Info.takes(&Method::OPTIONS));
}

#[test]
fn paths_are_decoded_and_the_query_dropped() {
    assert_eq!(decode_path("/bank/sync?x=1").as_deref(), Some("/bank/sync"));
    assert_eq!(
        decode_path("/relay/v1/%6Beys").as_deref(),
        Some("/relay/v1/keys")
    );
    assert_eq!(
        decode_path("/relay/v1/keys/a%2Fb").as_deref(),
        Some("/relay/v1/keys/a/b")
    );
    assert_eq!(decode_path("/a%zz"), None);
    assert_eq!(decode_path("/a%4"), None);
}

// ---------------------------------------------------------------- limiter

#[test]
fn ten_failures_a_minute_then_wait_for_the_oldest_to_expire() {
    let mut limiter = FailureLimiter::default();
    let start = Instant::now();
    for _ in 0..FAILURE_LIMIT {
        limiter.begin("a", start).unwrap();
        limiter.end("a", true, start);
    }
    assert_eq!(limiter.begin("a", start), Err(Duration::from_secs(60)));
    assert_eq!(
        limiter.begin("a", start + Duration::from_secs(30)),
        Err(Duration::from_secs(30))
    );
    // Less than a second left still says one second.
    assert_eq!(
        limiter.begin("a", start + Duration::from_millis(59_900)),
        Err(Duration::from_secs(1))
    );
    assert!(limiter.begin("b", start).is_ok(), "another client");
    assert!(limiter.begin("a", start + FAILURE_WINDOW).is_ok());
}

#[test]
fn attempts_in_progress_count_toward_the_limit() {
    let mut limiter = FailureLimiter::default();
    let now = Instant::now();
    for _ in 0..FAILURE_LIMIT {
        limiter.begin("a", now).unwrap();
    }
    assert!(limiter.begin("a", now).is_err());
    limiter.end("a", false, now);
    assert!(limiter.begin("a", now).is_ok(), "a success is taken back");
}

#[test]
fn succeeding_clients_take_no_room() {
    let mut limiter = FailureLimiter::default();
    let now = Instant::now();
    for n in 0..3 * MAX_FAILURE_CLIENTS {
        let client = n.to_string();
        limiter.begin(&client, now).unwrap();
        limiter.end(&client, false, now);
    }
    assert_eq!(limiter.len(), 0);
    limiter.begin("failing", now).unwrap();
    limiter.end("failing", true, now);
    let later = now + FAILURE_WINDOW;
    limiter.begin("failing", later).unwrap();
    limiter.end("failing", false, later);
    assert_eq!(
        limiter.len(),
        0,
        "a client whose failures expired is dropped"
    );
}

#[test]
fn a_full_limiter_forgets_the_oldest_last_failure() {
    let mut limiter = FailureLimiter::default();
    let start = Instant::now();
    let fail = |limiter: &mut FailureLimiter, client: &str, at: Instant| {
        limiter.begin(client, at).unwrap();
        limiter.end(client, true, at);
    };
    fail(&mut limiter, "first", start);
    let next = start + Duration::from_secs(1);
    for n in 0..MAX_FAILURE_CLIENTS - 1 {
        fail(&mut limiter, &n.to_string(), next);
    }
    assert_eq!(limiter.len(), MAX_FAILURE_CLIENTS);
    let later = start + Duration::from_secs(2);
    fail(&mut limiter, "first", later);
    fail(&mut limiter, "new", later);
    assert_eq!(limiter.len(), MAX_FAILURE_CLIENTS);
    assert!(limiter.holds("first"));
    assert!(limiter.holds("new"));
    assert!(!limiter.holds("0"), "the oldest last failure made room");
}

// ---------------------------------------------------------------- client address

fn xff(values: &[&str]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for value in values {
        headers.append("x-forwarded-for", value.parse().unwrap());
    }
    headers
}

#[test]
fn client_address_cases() {
    let proxies = [
        IpNet::parse("10.0.0.0/8").unwrap(),
        IpNet::parse("fd00::/8").unwrap(),
    ];
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let cases: [(Option<&str>, &[&str], ClientAddr); 13] = [
        (
            Some("203.0.113.9"),
            &[],
            ClientAddr::Known(ip("203.0.113.9")),
        ),
        (
            Some("203.0.113.9"),
            &["1.1.1.1"],
            ClientAddr::Known(ip("203.0.113.9")),
        ),
        (
            Some("::ffff:203.0.113.9"),
            &[],
            ClientAddr::Known(ip("203.0.113.9")),
        ),
        (None, &[], ClientAddr::Unknown),
        (
            Some("10.0.0.1"),
            &["203.0.113.9"],
            ClientAddr::Known(ip("203.0.113.9")),
        ),
        (
            Some("10.0.0.1"),
            &["1.1.1.1, 203.0.113.9, 10.0.0.2"],
            ClientAddr::Known(ip("203.0.113.9")),
        ),
        (
            Some("10.0.0.1"),
            &["1.1.1.1", "203.0.113.9"],
            ClientAddr::Known(ip("203.0.113.9")),
        ),
        (
            Some("10.0.0.1"),
            &["10.0.0.3, 10.0.0.2"],
            ClientAddr::Known(ip("10.0.0.3")),
        ),
        (Some("10.0.0.1"), &[], ClientAddr::Known(ip("10.0.0.1"))),
        (
            Some("10.0.0.1"),
            &["203.0.113.9:80"],
            ClientAddr::Known(ip("203.0.113.9")),
        ),
        (
            Some("10.0.0.1"),
            &["[2001:db8::7]:443"],
            ClientAddr::Known(ip("2001:db8::7")),
        ),
        (
            Some("10.0.0.1"),
            &["unknown"],
            ClientAddr::UnknownVia(ip("10.0.0.1")),
        ),
        (
            Some("fd00::1"),
            &["2001:db8::7"],
            ClientAddr::Known(ip("2001:db8::7")),
        ),
    ];
    for (peer, hops, want) in cases {
        assert_eq!(
            client_addr(peer.map(ip), &xff(hops), &proxies),
            want,
            "{peer:?} {hops:?}"
        );
    }
}

#[test]
fn ipv6_counts_by_its_64_and_unknown_hops_per_proxy() {
    let ip = |s: &str| ClientAddr::Known(s.parse().unwrap());
    assert_eq!(
        client_key(ip("2001:db8:1:2::1")),
        client_key(ip("2001:db8:1:2:ffff::9"))
    );
    assert_ne!(
        client_key(ip("2001:db8:1:2::1")),
        client_key(ip("2001:db8:1:3::1"))
    );
    assert_eq!(client_key(ClientAddr::Unknown), "");
    assert_eq!(
        client_key(ClientAddr::UnknownVia("10.0.0.1".parse().unwrap())),
        "unknown@10.0.0.1"
    );
}

#[test]
fn trusted_proxy_networks() {
    assert!(IpNet::parse("10.0.0.0/33").is_err());
    assert!(IpNet::parse("10.0.0.0/").is_err());
    assert!(IpNet::parse("10.0.0.0/+8").is_err());
    assert!(IpNet::parse("proxy").is_err());
    assert_eq!(IpNet::parse("10.1.2.3/8"), IpNet::parse("10.0.0.0/8"));
    // An IPv4-mapped network is its IPv4 network: /96 + n is IPv4 /n.
    assert_eq!(
        IpNet::parse("::ffff:10.0.0.0/104"),
        IpNet::parse("10.0.0.0/8")
    );
    assert_eq!(IpNet::parse("::ffff:10.1.2.3"), IpNet::parse("10.1.2.3/32"));
    assert_eq!(
        IpNet::parse("::ffff:10.1.2.3/128"),
        IpNet::parse("10.1.2.3/32")
    );
    assert_eq!(IpNet::parse("::ffff:0.0.0.0/96"), IpNet::parse("0.0.0.0/0"));
    assert!(IpNet::parse("::ffff:10.0.0.0/129").is_err());
    // Shorter than /96 would reach past the mapped range: refused, and said why.
    let short = IpNet::parse("::ffff:10.0.0.0/95").unwrap_err();
    assert!(short.contains("96"), "{short}");
    assert!(
        IpNet::parse("::ffff:10.0.0.0/8")
            .unwrap_err()
            .contains("96")
    );
    // An IPv6 network that takes in the mapped range would trust IPv4 peers it can never
    // match (peers are compared in their IPv4 form): refused with the same message.
    for overlapping in ["::/80", "::fffe:0:0/95", "::/0", "::/96x"] {
        let refused = IpNet::parse(overlapping);
        assert!(refused.is_err(), "{overlapping}");
    }
    for overlapping in ["::/80", "::fffe:0:0/95", "::/0"] {
        assert_eq!(
            IpNet::parse(overlapping).unwrap_err(),
            short,
            "{overlapping}"
        );
    }
    // Next to the mapped range, not over it.
    for beside in [
        "::/96",
        "::1/128",
        "fd00::/8",
        "::fffe:0:0/96",
        "64:ff9b::/96",
    ] {
        assert!(IpNet::parse(beside).is_ok(), "{beside}");
    }
}

#[test]
fn a_mapped_trusted_proxy_peer_and_a_mapped_network() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let hop = xff(&["203.0.113.9"]);
    for network in ["10.0.0.0/8", "::ffff:10.0.0.0/104"] {
        let proxies = [IpNet::parse(network).unwrap()];
        for peer in ["10.0.0.1", "::ffff:10.0.0.1"] {
            assert_eq!(
                client_addr(Some(ip(peer)), &hop, &proxies),
                ClientAddr::Known(ip("203.0.113.9")),
                "{network} {peer}"
            );
        }
        assert_eq!(
            client_addr(Some(ip("::ffff:11.0.0.1")), &hop, &proxies),
            ClientAddr::Known(ip("11.0.0.1")),
            "not a trusted proxy: its own address, mapped form undone"
        );
    }
}

// ---------------------------------------------------------------- token memory

fn digest(n: usize) -> [u8; 32] {
    let mut d = [0_u8; 32];
    d[..8].copy_from_slice(&(n as u64).to_le_bytes());
    d
}

#[test]
fn accepted_tokens_are_remembered_for_a_day_and_bounded() {
    let mut known = KnownTokens::default();
    let now = Instant::now();
    known.add(digest(0), now);
    assert!(known.has(&digest(0), now + KNOWN_FOR - Duration::from_secs(1)));
    assert!(!known.has(&digest(0), now + KNOWN_FOR));
    for n in 0..=MAX_KNOWN_TOKENS {
        known.add(digest(n), now);
    }
    assert_eq!(known.len(), MAX_KNOWN_TOKENS);
    assert!(!known.has(&digest(0), now), "the oldest went");
    assert!(known.has(&digest(MAX_KNOWN_TOKENS), now));
}

#[test]
fn the_relay_asks_the_bank_once_per_five_seconds_except_for_known_tokens() {
    let mut state = CheckState::default();
    let now = Instant::now();
    assert_eq!(state.reserve(&digest(1), now), Duration::ZERO);
    assert_eq!(state.reserve(&digest(2), now), BANK_CHECK_INTERVAL);
    assert_eq!(
        state.reserve(&digest(2), now + Duration::from_secs(2)),
        Duration::from_secs(3)
    );
    state.store(digest(1), Outcome::Accepted, Duration::ZERO, now);
    assert_eq!(
        state.reserve(&digest(1), now),
        Duration::ZERO,
        "known: no turn"
    );
    assert_eq!(
        state.reserve(&digest(2), now),
        BANK_CHECK_INTERVAL,
        "and took none"
    );
    state.store(digest(1), Outcome::Refused, Duration::ZERO, now);
    assert_eq!(
        state.reserve(&digest(1), now),
        BANK_CHECK_INTERVAL,
        "a refusal forgets it"
    );
}

#[test]
fn answers_are_kept_for_their_time() {
    let mut state = CheckState::default();
    let now = Instant::now();
    state.store(digest(1), Outcome::Accepted, Duration::ZERO, now);
    state.store(digest(2), Outcome::Refused, Duration::ZERO, now);
    state.store(digest(3), Outcome::Unavailable, Duration::from_secs(7), now);
    let just_before = |d: Duration| now + d - Duration::from_millis(1);
    assert_eq!(
        state.cached(&digest(1), just_before(ACCEPTED_FOR)),
        Some((Outcome::Accepted, Duration::ZERO))
    );
    assert_eq!(state.cached(&digest(1), now + ACCEPTED_FOR), None);
    assert_eq!(
        state.cached(&digest(2), just_before(REFUSED_FOR)),
        Some((Outcome::Refused, Duration::ZERO))
    );
    assert_eq!(state.cached(&digest(2), now + REFUSED_FOR), None);
    assert_eq!(
        state.cached(&digest(3), now + Duration::from_secs(2)),
        Some((Outcome::Unavailable, Duration::from_secs(5)))
    );
    assert_eq!(state.cached(&digest(3), now + Duration::from_secs(7)), None);
    // An outage changes nothing in what is known about a token.
    state.store(digest(1), Outcome::Unavailable, Duration::from_secs(5), now);
    assert!(state.known().has(&digest(1), now));
}

#[test]
fn the_banks_client_info_is_kept_a_minute_of_the_ten_an_answer_is() {
    // go-monobank-sdk: profileFor (1 minute) is shorter than acceptedFor (10 minutes);
    // the profile is personal data, kept only for client-info.
    let mut state = CheckState::default();
    let now = Instant::now();
    let profile = Profile::new(br#"{"clientId":"c"}"#.to_vec());
    state.store_with(
        digest(1),
        Outcome::Accepted,
        Duration::ZERO,
        now,
        Some(profile.clone()),
    );
    let just_before = |d: Duration| now + d - Duration::from_millis(1);
    assert_eq!(
        state.cached_with(&digest(1), just_before(PROFILE_FOR), true),
        Some((Outcome::Accepted, Duration::ZERO, Some(profile)))
    );
    assert_eq!(
        state.cached_with(&digest(1), now + PROFILE_FOR, true),
        None,
        "the profile is gone: the bank is asked again"
    );
    assert_eq!(
        state.cached_with(&digest(1), now + PROFILE_FOR, false),
        Some((Outcome::Accepted, Duration::ZERO, None)),
        "the answer is still kept"
    );
}

#[test]
fn an_outage_while_reading_the_profile_keeps_the_answer() {
    let mut state = CheckState::default();
    let now = Instant::now();
    state.store_with(digest(1), Outcome::Accepted, Duration::ZERO, now, None);
    let later = now + Duration::from_secs(100);
    state.store_with(
        digest(1),
        Outcome::Unavailable,
        Duration::from_secs(30),
        later,
        None,
    );
    assert_eq!(
        state.cached_with(&digest(1), later, false),
        Some((Outcome::Accepted, Duration::ZERO, None)),
        "still accepted"
    );
    assert_eq!(
        state.cached_with(&digest(1), later + Duration::from_secs(10), true),
        Some((Outcome::Unavailable, Duration::from_secs(20), None)),
        "the profile waits for the bank's Retry-After"
    );
    assert_eq!(
        state.cached_with(&digest(1), later + Duration::from_secs(30), true),
        None
    );
    assert!(state.known().has(&digest(1), later));
}

#[test]
fn an_edge_block_pauses_every_bank_call_of_the_relay() {
    let mut state = CheckState::default();
    let now = Instant::now();
    state.store(digest(1), Outcome::Accepted, Duration::ZERO, now);
    assert_eq!(state.paused(now), None);
    state.pause(Duration::from_secs(30), now);
    // A token accepted earlier waits too, and so does a new one.
    assert_eq!(state.paused(now), Some(Duration::from_secs(30)));
    assert_eq!(state.reserve(&digest(1), now), Duration::from_secs(30));
    assert_eq!(
        state.reserve(&digest(2), now + Duration::from_secs(10)),
        Duration::from_secs(20)
    );
    // When two blocks overlap the later end wins: a block never shortens the pause.
    state.pause(Duration::from_secs(5), now + Duration::from_secs(1));
    assert_eq!(
        state.paused(now + Duration::from_secs(10)),
        Some(Duration::from_secs(20))
    );
    state.pause(Duration::from_secs(20), now + Duration::from_secs(10));
    assert_eq!(
        state.paused(now + Duration::from_secs(10)),
        Some(Duration::from_secs(20))
    );
    let after = now + Duration::from_secs(30);
    assert_eq!(state.paused(after), None);
    assert_eq!(
        state.reserve(&digest(1), after),
        Duration::ZERO,
        "known again"
    );
    assert_eq!(state.reserve(&digest(2), after), Duration::ZERO);
    // What is known about the token is untouched.
    assert!(state.known().has(&digest(1), after));
}

#[test]
fn a_later_block_that_ends_later_lengthens_the_pause() {
    let mut state = CheckState::default();
    let now = Instant::now();
    state.pause(Duration::from_secs(5), now);
    state.pause(Duration::from_secs(29), now + Duration::from_secs(2));
    state.pause(Duration::from_secs(20), now + Duration::from_secs(3));
    assert_eq!(
        state.paused(now + Duration::from_secs(30)),
        Some(Duration::from_secs(1))
    );
    assert_eq!(state.paused(now + Duration::from_secs(31)), None);
}

#[test]
fn the_answer_cache_is_bounded() {
    let mut state = CheckState::default();
    let now = Instant::now();
    for n in 0..MAX_CHECK_CACHE + 10 {
        state.store(digest(n), Outcome::Refused, Duration::ZERO, now);
    }
    assert_eq!(state.cache_len(), MAX_CHECK_CACHE);
}

#[test]
fn only_401_and_403_refuse_a_token() {
    let five = BANK_CHECK_INTERVAL;
    assert_eq!(
        status_outcome(StatusCode::UNAUTHORIZED, false, None),
        (Outcome::Refused, Duration::ZERO)
    );
    assert_eq!(
        status_outcome(StatusCode::FORBIDDEN, false, Some(Duration::from_secs(9))),
        (Outcome::Refused, Duration::ZERO)
    );
    for (status, retry_after, wait) in [
        (429, None, five),
        (429, Some(1), five),
        (429, Some(120), Duration::from_secs(120)),
        (503, Some(3600), MAX_BANK_WAIT),
        (500, None, five),
        (404, None, five),
        (400, None, five),
        (302, None, five),
    ] {
        assert_eq!(
            status_outcome(
                StatusCode::from_u16(status).unwrap(),
                false,
                retry_after.map(Duration::from_secs)
            ),
            (Outcome::Unavailable, wait),
            "{status}"
        );
    }
    // monobank's edge answers a blocked IP with an HTML 403 (maintainer, 2026-12-23):
    // the bank is out of reach, the token says nothing.
    assert_eq!(
        status_outcome(StatusCode::FORBIDDEN, true, None),
        (Outcome::Unavailable, five)
    );
    assert_eq!(
        status_outcome(StatusCode::FORBIDDEN, true, Some(Duration::from_secs(60))),
        (Outcome::Unavailable, Duration::from_secs(60))
    );
    assert_eq!(
        status_outcome(StatusCode::FORBIDDEN, true, Some(Duration::from_secs(3600))),
        (Outcome::Unavailable, MAX_BANK_WAIT)
    );
    // An HTML 401 is still a refusal: only the 403 is the edge's.
    assert_eq!(
        status_outcome(StatusCode::UNAUTHORIZED, true, None),
        (Outcome::Refused, Duration::ZERO)
    );
}

#[test]
fn the_client_id_is_one_string_member() {
    assert_eq!(
        client_id_of(br#"{"clientId":"c1","name":"N"}"#).as_deref(),
        Some("c1")
    );
    for body in [
        &br#"{"name":"N"}"#[..],
        br#"{"clientId":1}"#,
        br#"{"clientId":null}"#,
        br#"{"clientId":"a","clientId":"b"}"#,
        br#"["clientId"]"#,
        b"",
    ] {
        assert_eq!(
            client_id_of(body),
            None,
            "{}",
            String::from_utf8_lossy(body)
        );
    }
}

// ---------------------------------------------------------------- bodies

#[test]
fn key_bodies_are_read_strictly() {
    let ok = [
        "{}",
        r#"{"expiresAt":null}"#,
        r#"{"\u006eame":"x"}"#,
        r#"{"name":"x","scope":{"accounts":["a"],"mcc":[1,[2,3]]},"maxTargets":3,"expiresAt":4102444800}"#,
        " {\"name\":\"x\"} ",
    ];
    for body in ok {
        assert!(read_key_fields(body.as_bytes()).is_ok(), "{body}");
    }
    let bad_request: [&[u8]; 23] = [
        b"",
        b"[]",
        b"{} {}",
        br#"{"name":"x"}x"#,
        br#"{"name":"a","name":"b"}"#,
        br#"{"name":"a","\u006eame":"b"}"#,
        br#"{"scope":{},"scope":{"direction":"debit"}}"#,
        br#"{"scope":{"direction":"credit"},"SCOPE":null}"#,
        br#"{"name":"x","admin":true}"#,
        br#"{"name":1}"#,
        br#"{"name":null}"#,
        br#"{"name":"\ud800"}"#,
        b"{\"name\":\"\xff\"}",
        b"{\"\xff\":1}",
        br#"{"maxTargets":0}"#,
        br#"{"maxTargets":-1}"#,
        br#"{"maxTargets":1.0}"#,
        br#"{"maxTargets":1e1}"#,
        br#"{"maxTargets":"2"}"#,
        br#"{"maxTargets":2147483648}"#,
        br#"{"expiresAt":-0}"#,
        br#"{"expiresAt":"2030-01-01"}"#,
        br#"{"expiresAt":9223372036854775808}"#,
    ];
    for body in bad_request {
        let error = read_key_fields(body).unwrap_err();
        assert!(
            matches!(error, super::body::BodyError::Request(_)),
            "{}: {error:?}",
            String::from_utf8_lossy(body)
        );
    }
    let bad_filter: [&[u8]; 9] = [
        br#"{"scope":null}"#,
        br#"{"scope":[]}"#,
        br#"{"scope":{"accounts":[]}}"#,
        br#"{"scope":{"hold":true,"hold":false}}"#,
        br#"{"scope":{"Hold":true}}"#,
        br#"{"scope":{"accounts":["\ud800"]}}"#,
        br#"{"scope":{"hold":null}}"#,
        br#"{"scope":{"minAmount":-0}}"#,
        b"{\"scope\":{\"accounts\":[\"\xff\"]}}",
    ];
    for body in bad_filter {
        let error = read_key_fields(body).unwrap_err();
        assert!(
            matches!(error, super::body::BodyError::Filter(_)),
            "{}: {error:?}",
            String::from_utf8_lossy(body)
        );
    }
}

#[test]
fn an_unknown_field_is_named_cut_and_escaped() {
    let long = "ж".repeat(100);
    let body = format!(r#"{{"{long}":1}}"#);
    let super::body::BodyError::Request(text) = read_key_fields(body.as_bytes()).unwrap_err()
    else {
        panic!("not BAD_REQUEST");
    };
    assert_eq!(text, format!("unknown field \"{}\"", "ж".repeat(64)));
    let super::body::BodyError::Request(text) =
        read_key_fields(br#"{"a\"b\u0001":1}"#).unwrap_err()
    else {
        panic!("not BAD_REQUEST");
    };
    assert_eq!(text, r#"unknown field "a\"b\u0001""#);
}

#[test]
fn a_body_over_64_kib_is_refused() {
    let ids = vec![r#""acc-0""#; (64 << 10) / 8].join(",");
    let body = format!(r#"{{"scope":{{"accounts":[{ids}]}}}}"#);
    assert!(body.len() > 64 << 10);
    assert!(matches!(
        read_key_fields(body.as_bytes()),
        Err(super::body::BodyError::Request(_))
    ));
}

// ---------------------------------------------------------------- the API

/// A clock the tests set, in unix seconds.
#[derive(Clone)]
struct TestClock(Arc<AtomicI64>);

impl TestClock {
    fn new() -> Self {
        Self(Arc::new(AtomicI64::new(1_800_000_000)))
    }

    fn advance(&self, seconds: i64) {
        self.0.fetch_add(seconds, Ordering::SeqCst);
    }

    fn get(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn api(config: RelayApi) -> Api {
    api_with(config, None, &TestClock::new())
}

fn api_with(config: RelayApi, owner: Option<Arc<OwnerAccounts>>, clock: &TestClock) -> Api {
    let clock = clock.clone();
    config
        .build_with(owner, Arc::new(move || clock.get()))
        .unwrap()
}

fn admin_api() -> Api {
    api(RelayApi::new(INGRESS).admin_secret(ADMIN.into()))
}

struct Answer {
    status: u16,
    headers: HeaderMap,
    body: Value,
}

async fn call_with(
    api: &Api,
    method: Method,
    path: &str,
    headers: HeaderMap,
    body: &str,
    peer: Option<&str>,
) -> Answer {
    let response = serve(
        Some(api),
        false,
        &method,
        path,
        &headers,
        || std::future::ready(Some(body)),
        peer.map(|p| p.parse().unwrap()),
    )
    .await
    .into_response();
    assert_eq!(response.headers()["x-mono-relay"], "1");
    assert_eq!(response.headers()["cache-control"], "no-store");
    let value = if response.body().is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(response.body()).unwrap()
    };
    Answer {
        status: response.status().as_u16(),
        headers: response.headers().clone(),
        body: value,
    }
}

fn token(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if !value.is_empty() {
        headers.insert(
            "x-token",
            HeaderValue::from_bytes(value.as_bytes()).unwrap(),
        );
    }
    headers
}

async fn call(api: &Api, method: Method, path: &str, credential: &str, body: &str) -> Answer {
    call_with(api, method, path, token(credential), body, None).await
}

fn code(answer: &Answer) -> &str {
    answer.body["errCode"].as_str().unwrap_or("")
}

#[tokio::test]
async fn info_needs_no_credential() {
    let api = admin_api();
    let answer = call(&api, Method::GET, "/relay/v1/info", "", "").await;
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.body,
        json!({"protocol": "relay/1", "features": ["pull"]})
    );
    assert_eq!(answer.headers["content-type"], "application/json");
}

#[tokio::test]
async fn bank_paths_unknown_paths_and_methods() {
    let api = admin_api();
    for path in [
        "/bank/sync",
        "/bank/currency",
        "/bank",
        "/bank/",
        "/bank/sync?x=1",
    ] {
        for credential in ["", ADMIN] {
            let answer = call(&api, Method::GET, path, credential, "").await;
            assert_eq!((answer.status, code(&answer)), (404, "NOT_FOUND"), "{path}");
        }
        let answer = call(&api, Method::POST, path, "", "").await;
        assert_eq!(answer.status, 404, "/bank/* stays 404 for every method");
    }
    for (method, path) in [
        (Method::GET, "/"),
        (Method::GET, "/relay/v1/nothing"),
        (Method::POST, "/relay/v1/nothing"),
        (Method::PATCH, "/relay/v1/keys/zzzzzzzzzz"),
        (Method::DELETE, "/relay/v1/keys/zzzzzzzzzz"),
        (Method::GET, "/relay/v1/keys/"),
        (Method::GET, "/relay/v1/keys/abcdefgh23/more"),
        (Method::GET, "/relay/v2/info"),
        (Method::PATCH, "/relay/v1/keys/../keys"),
        (Method::PATCH, "/relay/v1/keys/not-an-id"),
    ] {
        let answer = call(&api, method.clone(), path, ADMIN, "{}").await;
        assert_eq!(
            (answer.status, code(&answer)),
            (404, "NOT_FOUND"),
            "{method} {path}"
        );
    }
    let other = Method::from_bytes(b"OTHER").unwrap();
    for (path, allow) in [
        ("/relay/v1/info", "GET"),
        ("/relay/v1/whoami", "GET"),
        ("/relay/v1/keys", "GET, POST"),
        ("/relay/v1/keys/abcdefgh23", "PATCH, DELETE"),
    ] {
        for method in [
            Method::GET,
            Method::HEAD,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
            other.clone(),
        ] {
            if allow.split(", ").any(|m| m == method.as_str()) {
                continue;
            }
            // Without a credential: the method is refused first.
            let answer = call(&api, method.clone(), path, "", "").await;
            assert_eq!(answer.status, 405, "{method} {path}");
            assert_eq!(answer.headers["allow"], allow);
            assert_eq!(code(&answer), "METHOD_NOT_ALLOWED");
        }
    }
    let answer = call(&api, Method::GET, "/a%zz", "", "").await;
    assert_eq!((answer.status, code(&answer)), (400, "BAD_REQUEST"));
}

#[tokio::test]
async fn without_the_api_every_path_is_404_and_stopping_is_503() {
    for path in ["/relay/v1/info", "/relay/v1/whoami"] {
        let response = serve(
            None,
            false,
            &Method::GET,
            path,
            &HeaderMap::new(),
            || std::future::ready(Some(b"")),
            None,
        )
        .await
        .into_response();
        assert_eq!(response.status(), 404);
    }
    let api = admin_api();
    for (path, method, status, want) in [
        ("/relay/v1/whoami", Method::GET, 503, "SHUTTING_DOWN"),
        ("/relay/v1/nothing", Method::GET, 503, "SHUTTING_DOWN"),
        ("/relay/v1/info", Method::POST, 503, "SHUTTING_DOWN"),
        ("/bank/sync", Method::GET, 404, "NOT_FOUND"),
    ] {
        let response = serve(
            Some(&api),
            true,
            &method,
            path,
            &token(ADMIN),
            || std::future::ready(Some(b"")),
            None,
        )
        .await
        .into_response();
        assert_eq!(response.status(), status, "{path}");
        let body: Value = serde_json::from_slice(response.body()).unwrap();
        assert_eq!(body["errCode"], want);
    }
}

#[tokio::test]
async fn whoami_of_each_credential() {
    let api = admin_api();
    let issued = api
        .keys
        .issue(
            KeyRequest::new("bot")
                .scope(Filter::default().direction(Direction::Credit))
                .max_targets(2)
                .expires_at(jiff::Timestamp::from_second(FUTURE).unwrap())
                .into(),
        )
        .await
        .unwrap();
    let answer = call(
        &api,
        Method::GET,
        "/relay/v1/whoami",
        issued.key.expose_secret(),
        "",
    )
    .await;
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.body,
        json!({"kind":"key","id":issued.info.id.as_str(),"name":"bot","scope":{"direction":"credit"},"maxTargets":2,"expiresAt":FUTURE})
    );
    let answer = call(&api, Method::GET, "/relay/v1/whoami", ADMIN, "").await;
    assert_eq!(
        answer.body,
        json!({"kind":"admin","id":"admin","name":"admin","scope":{},"maxTargets":null,"expiresAt":null})
    );
}

#[tokio::test]
async fn credentials_that_are_not_accepted() {
    let api = admin_api();
    let issued = api.keys.issue(KeyRequest::new("").into()).await.unwrap();
    let key = issued.key.expose_secret().to_owned();
    let last = if key.ends_with('A') { "B" } else { "A" };
    let wrong = format!("{}{last}", &key[..57]);
    let answer = call(&api, Method::GET, "/relay/v1/whoami", "", "").await;
    assert_eq!((answer.status, code(&answer)), (401, "UNAUTHORIZED"));
    let mut empty = HeaderMap::new();
    empty.insert("x-token", HeaderValue::from_static(""));
    let answer = call_with(&api, Method::GET, "/relay/v1/whoami", empty, "", None).await;
    assert_eq!(answer.status, 401);
    for credential in [
        format!("mrk_zzzzzzzzzz_{}", &key[15..]),
        wrong,
        format!("{ADMIN}x"),
        "some-token".to_owned(),
        format!("mrk_{ADMIN}"),
    ] {
        let answer = call(&api, Method::GET, "/relay/v1/whoami", &credential, "").await;
        assert_eq!(
            (answer.status, code(&answer)),
            (403, "FORBIDDEN"),
            "{credential}"
        );
    }
    let mut twice = HeaderMap::new();
    twice.append("x-token", ADMIN.parse().unwrap());
    twice.append("x-token", ADMIN.parse().unwrap());
    let answer = call_with(&api, Method::GET, "/relay/v1/whoami", twice, "", None).await;
    assert_eq!(answer.status, 403, "X-Token twice is not accepted");
}

#[tokio::test]
async fn keys_over_http() {
    let api = admin_api();
    let answer = call(
        &api,
        Method::POST,
        "/relay/v1/keys",
        ADMIN,
        r#"{"name":"family bot","scope":{"accounts":["jar-1"],"direction":"credit"},"maxTargets":2,"expiresAt":4102444800}"#,
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let id = answer.body["id"].as_str().unwrap().to_owned();
    let key = answer.body["key"].as_str().unwrap().to_owned();
    assert_eq!(parse_key(key.as_bytes()).unwrap().as_str(), id);

    let answer = call(&api, Method::GET, "/relay/v1/keys", ADMIN, "").await;
    assert_eq!(answer.status, 200);
    assert!(
        !answer.body.to_string().contains(&key[15..]),
        "shown only when issued"
    );
    assert_eq!(
        answer.body,
        json!({"keys":[{"id":id,"name":"family bot","scope":{"accounts":["jar-1"],"direction":"credit"},
            "maxTargets":2,"expiresAt":FUTURE,"createdAt":1_800_000_000,"lastUsedAt":null}]})
    );

    // The new key works, but may not manage keys.
    assert_eq!(
        call(&api, Method::GET, "/relay/v1/whoami", &key, "")
            .await
            .status,
        200
    );
    let one = format!("/relay/v1/keys/{id}");
    for (method, path, body) in [
        (Method::GET, "/relay/v1/keys", ""),
        (Method::POST, "/relay/v1/keys", "{}"),
        (Method::PATCH, one.as_str(), r#"{"maxTargets":9}"#),
        (Method::DELETE, one.as_str(), ""),
    ] {
        let answer = call(&api, method.clone(), path, &key, body).await;
        assert_eq!(
            (answer.status, code(&answer)),
            (403, "FORBIDDEN"),
            "{method} {path}"
        );
    }
    // An error of the body goes only to those who may manage keys.
    let answer = call(
        &api,
        Method::POST,
        "/relay/v1/keys",
        &key,
        r#"{"secret-field":1}"#,
    )
    .await;
    assert!(!answer.body.to_string().contains("secret-field"));

    let answer = call(
        &api,
        Method::PATCH,
        &one,
        ADMIN,
        r#"{"name":"renamed","scope":{},"expiresAt":null}"#,
    )
    .await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(answer.body["name"], "renamed");
    assert_eq!(answer.body["scope"], json!({}));
    assert_eq!(answer.body["expiresAt"], Value::Null);
    assert_eq!(answer.body["maxTargets"], 2);
    assert_eq!(
        answer.body["lastUsedAt"], 1_800_000_000,
        "the key was used for whoami"
    );

    let answer = call(&api, Method::DELETE, &one, ADMIN, "").await;
    assert_eq!(answer.status, 204);
    assert_eq!(answer.body, Value::Null);
    assert!(!answer.headers.contains_key("content-type"));
    assert_eq!(
        call(&api, Method::GET, "/relay/v1/whoami", &key, "")
            .await
            .status,
        403
    );
    let answer = call(&api, Method::DELETE, &one, ADMIN, "").await;
    assert_eq!((answer.status, code(&answer)), (404, "NOT_FOUND"));
}

#[tokio::test]
async fn too_many_keys_is_409() {
    let api = api(RelayApi::new(INGRESS)
        .admin_secret(ADMIN.into())
        .max_keys(1));
    assert_eq!(
        call(&api, Method::POST, "/relay/v1/keys", ADMIN, "{}")
            .await
            .status,
        200
    );
    let answer = call(&api, Method::POST, "/relay/v1/keys", ADMIN, "{}").await;
    assert_eq!((answer.status, code(&answer)), (409, "TOO_MANY_KEYS"));
}

#[tokio::test]
async fn name_and_expiry_bounds_in_post_and_patch() {
    let api = admin_api();
    let issued = api.keys.issue(KeyRequest::new("").into()).await.unwrap();
    let one = format!("/relay/v1/keys/{}", issued.info.id);
    for (body, want) in [
        (format!(r#"{{"name":"{}"}}"#, "a".repeat(256)), 200),
        (format!(r#"{{"name":"{}"}}"#, "a".repeat(257)), 400),
        (format!(r#"{{"name":"{}"}}"#, "ї".repeat(128)), 200),
        (format!(r#"{{"name":"{}"}}"#, "ї".repeat(129)), 400),
        (r#"{"expiresAt":253402207200}"#.to_owned(), 200),
        (r#"{"expiresAt":253402207201}"#.to_owned(), 400),
        (r#"{"expiresAt":9223372036854775807}"#.to_owned(), 400),
        (r#"{"expiresAt":1800000000}"#.to_owned(), 400),
        (r#"{"expiresAt":1800000001}"#.to_owned(), 200),
        (r#"{"expiresAt":0}"#.to_owned(), 400),
    ] {
        for (method, path) in [
            (Method::POST, "/relay/v1/keys"),
            (Method::PATCH, one.as_str()),
        ] {
            let answer = call(&api, method.clone(), path, ADMIN, &body).await;
            assert_eq!(answer.status, want, "{method} {body}");
            if want != 200 {
                assert_eq!(code(&answer), "BAD_REQUEST");
            }
        }
    }
    assert!(matches!(
        api.keys
            .issue(KeyRequest::new("a".repeat(257)).into())
            .await,
        Err(KeyError::Invalid(_))
    ));
    assert!(matches!(
        api.keys
            .issue(KeyRequest::new("").max_targets(0).into())
            .await,
        Err(KeyError::Invalid(_))
    ));
}

#[tokio::test]
async fn an_expired_key_is_refused_listed_nowhere_and_not_found() {
    let clock = TestClock::new();
    let api = api_with(
        RelayApi::new(INGRESS).admin_secret(ADMIN.into()),
        None,
        &clock,
    );
    let request =
        KeyRequest::new("").expires_at(jiff::Timestamp::from_second(clock.get() + 60).unwrap());
    let issued = api.keys.issue(request.into()).await.unwrap();
    let key = issued.key.expose_secret();
    assert_eq!(
        call(&api, Method::GET, "/relay/v1/whoami", key, "")
            .await
            .status,
        200
    );
    clock.advance(60);
    assert_eq!(
        call(&api, Method::GET, "/relay/v1/whoami", key, "")
            .await
            .status,
        403
    );
    assert_eq!(api.keys.list(), Vec::new());
    let one = format!("/relay/v1/keys/{}", issued.info.id);
    assert_eq!(
        call(&api, Method::PATCH, &one, ADMIN, "{}").await.status,
        404
    );
    assert_eq!(
        call(&api, Method::DELETE, &one, ADMIN, "").await.status,
        404
    );
}

// ---------------------------------------------------------------- limits over HTTP

fn wrong_key(n: usize) -> String {
    format!("mrk_zzzzzzzzzz_{:_>43}", n)
}

#[tokio::test(start_paused = true)]
async fn failed_credentials_are_limited_per_address() {
    let api = admin_api();
    let limited = Some("198.51.100.7");
    let get = |credential: &str, peer: Option<&'static str>| {
        call_with(
            &api,
            Method::GET,
            "/relay/v1/whoami",
            token(credential),
            "",
            peer,
        )
    };
    for _ in 0..3 {
        assert_eq!(
            get("", limited).await.status,
            401,
            "a missing token is not a failure"
        );
    }
    for n in 0..FAILURE_LIMIT {
        assert_eq!(get(&wrong_key(n), limited).await.status, 403);
    }
    let answer = get(&wrong_key(99), limited).await;
    assert_eq!((answer.status, code(&answer)), (429, "RATE_LIMITED"));
    assert_eq!(answer.headers["retry-after"], "60");
    assert_eq!(
        get(ADMIN, limited).await.status,
        429,
        "nothing else is checked"
    );
    assert_eq!(
        get(ADMIN, Some("203.0.113.5")).await.status,
        200,
        "own counter"
    );
    tokio::time::advance(Duration::from_secs(30)).await;
    assert_eq!(get(ADMIN, limited).await.headers["retry-after"], "30");
    tokio::time::advance(Duration::from_secs(30)).await;
    assert_eq!(get(ADMIN, limited).await.status, 200);
}

#[tokio::test(start_paused = true)]
async fn a_valid_key_passes_a_limited_address() {
    let api = admin_api();
    let issued = api.keys.issue(KeyRequest::new("").into()).await.unwrap();
    let key = issued.key.expose_secret();
    let peer = Some("198.51.100.7");
    for n in 0..FAILURE_LIMIT {
        call_with(
            &api,
            Method::GET,
            "/relay/v1/whoami",
            token(&wrong_key(n)),
            "",
            peer,
        )
        .await;
    }
    let answer = call_with(&api, Method::GET, "/relay/v1/whoami", token(key), "", peer).await;
    assert_eq!(answer.status, 200);
    let answer = call_with(&api, Method::GET, "/relay/v1/keys", token(key), "", peer).await;
    assert_eq!(answer.status, 403, "accepted, but may not manage keys");
    let answer = call_with(
        &api,
        Method::GET,
        "/relay/v1/whoami",
        token(&wrong_key(1)),
        "",
        peer,
    )
    .await;
    assert_eq!(answer.status, 429, "a wrong key from there still is 429");
}

#[tokio::test(start_paused = true)]
async fn ipv6_by_64_and_unknown_addresses_together() {
    let api = admin_api();
    for n in 0..FAILURE_LIMIT {
        let peer = format!("2001:db8:1:2::{:x}", n + 1);
        call_with(
            &api,
            Method::GET,
            "/relay/v1/whoami",
            token(&wrong_key(n)),
            "",
            Some(&peer),
        )
        .await;
    }
    let get = |peer: Option<&'static str>| {
        call_with(
            &api,
            Method::GET,
            "/relay/v1/whoami",
            token(ADMIN),
            "",
            peer,
        )
    };
    assert_eq!(get(Some("2001:db8:1:2:ffff::1")).await.status, 429);
    assert_eq!(get(Some("2001:db8:1:3::1")).await.status, 200);
    for n in 0..FAILURE_LIMIT {
        call_with(
            &api,
            Method::GET,
            "/relay/v1/whoami",
            token(&wrong_key(n)),
            "",
            None,
        )
        .await;
    }
    assert_eq!(get(None).await.status, 429, "no address shares one counter");
}

#[tokio::test(start_paused = true)]
async fn unknown_hops_are_counted_per_proxy() {
    let api = &api(RelayApi::new(INGRESS)
        .admin_secret(ADMIN.into())
        .trusted_proxies(["10.0.0.0/8"]));
    let via = |credential: String, hop: &'static str| {
        let mut headers = token(&credential);
        headers.insert("x-forwarded-for", hop.parse().unwrap());
        async move {
            call_with(
                api,
                Method::GET,
                "/relay/v1/whoami",
                headers,
                "",
                Some("10.0.0.1"),
            )
            .await
            .status
        }
    };
    for n in 0..FAILURE_LIMIT {
        assert_eq!(via(wrong_key(n), "unknown").await, 403);
    }
    assert_eq!(via(ADMIN.to_owned(), "unknown").await, 429);
    assert_eq!(via(ADMIN.to_owned(), "203.0.113.9:4444").await, 200);
    let answer = call_with(api, Method::GET, "/relay/v1/whoami", token(ADMIN), "", None).await;
    assert_eq!(
        answer.status, 200,
        "not the counter of peers without an address"
    );
}

#[tokio::test]
async fn parallel_attempts_cannot_pass_the_limit() {
    let api = Arc::new(admin_api());
    let tasks: Vec<_> = (0..64)
        .map(|n| {
            let api = Arc::clone(&api);
            tokio::spawn(async move {
                call_with(
                    &api,
                    Method::GET,
                    "/relay/v1/whoami",
                    token(&wrong_key(n)),
                    "",
                    Some("198.51.100.7"),
                )
                .await
                .status
            })
        })
        .collect();
    let mut forbidden = 0;
    for task in tasks {
        match task.await.unwrap() {
            403 => forbidden += 1,
            429 => {}
            other => panic!("{other}"),
        }
    }
    assert!(forbidden <= FAILURE_LIMIT);
}

// ---------------------------------------------------------------- build checks

#[test]
fn build_refuses_bad_options() {
    let build = |config: RelayApi| config.build_with(None, Arc::new(|| 0)).map(|_| ());
    assert!(build(RelayApi::new(INGRESS).admin_secret("x".repeat(31).into())).is_err());
    assert!(build(RelayApi::new(INGRESS).admin_secret("ї".repeat(31).into())).is_err());
    assert!(build(RelayApi::new(INGRESS).admin_secret(SAMPLE_KEY.into())).is_err());
    assert!(build(RelayApi::new(INGRESS).admin_secret("x".repeat(32).into())).is_ok());
    assert!(build(RelayApi::new(INGRESS).admin_secret("".into())).is_ok());
    assert!(build(RelayApi::new("not a url")).is_err());
    assert!(build(RelayApi::new("https://u:p@relay.example/")).is_err());
    assert!(
        build(RelayApi::new("http://relay.example/hook")).is_ok(),
        "behind a proxy"
    );
    assert!(build(RelayApi::new(INGRESS).max_keys(0)).is_err());
    assert!(build(RelayApi::new(INGRESS).max_targets(0)).is_err());
    assert!(build(RelayApi::new(INGRESS).failure_ttl(Duration::ZERO)).is_err());
    assert!(build(RelayApi::new(INGRESS).max_pull_bytes(0)).is_err());
    assert!(build(RelayApi::new(INGRESS).max_pull_bytes(1)).is_ok());
    assert!(build(RelayApi::new(INGRESS).trusted_proxies(["proxy"])).is_err());
    assert!(build(RelayApi::new(INGRESS).trusted_proxies(["::ffff:10.0.0.0/104"])).is_ok());
    let mapped = RelayApi::new(INGRESS)
        .trusted_proxies(["::ffff:10.0.0.0/8"])
        .build_with(None, Arc::new(|| 0))
        .err()
        .unwrap()
        .to_string();
    assert!(mapped.contains("/96"), "{mapped}");
    assert!(build(RelayApi::new(INGRESS).account_token_check(Client::new("x"))).is_err());
    assert!(
        build(
            RelayApi::new(INGRESS)
                .account_token_check(Client::new("x"))
                .account_client_id(ClientId::from("c1"))
        )
        .is_ok()
    );
}

#[test]
fn debug_shows_no_secret() {
    let config = RelayApi::new("https://relay.example/mono/secret-path")
        .admin_secret(ADMIN.into())
        .account_client_id(ClientId::from("client-id-1"));
    let text = format!("{config:?}");
    assert!(
        !text.contains("secret-path") && !text.contains(ADMIN) && !text.contains("client-id-1"),
        "{text}"
    );
    let update = KeyUpdate::new().name("Олена's bot");
    assert!(!format!("{update:?}").contains("Олена"));
    assert!(!format!("{:?}", KeyRequest::new("Олена")).contains("Олена"));
}

// ---------------------------------------------------------------- key changes and the state file

/// A state file in a directory of its own, removed when the test ends, also by a failed
/// assertion.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Some(dir) = self.0.parent() {
            std::fs::remove_dir_all(dir).ok();
        }
    }
}

impl std::ops::Deref for TempFile {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempFile {
    fn as_ref(&self) -> &Path {
        self
    }
}

impl AsRef<std::ffi::OsStr> for TempFile {
    fn as_ref(&self) -> &std::ffi::OsStr {
        self.0.as_os_str()
    }
}

fn temp_file(name: &str) -> TempFile {
    let dir = std::env::temp_dir().join(format!(
        "monobank-relay-{}-{name}-{}",
        std::process::id(),
        jiff::Timestamp::now().as_nanosecond()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    TempFile(dir.join("state.json"))
}

fn with_writer(mut api: Api, writer: Writer) -> Api {
    Arc::get_mut(&mut api.keys).unwrap().set_writer(writer);
    api
}

fn failing_writer() -> Writer {
    Arc::new(|_: &Path, _: &[u8]| Err(WriteError::Failed(std::io::Error::other("disk full"))))
}

#[tokio::test]
async fn the_state_file_keeps_digests_only_across_restarts() {
    let path = temp_file("restart");
    let clock = TestClock::new();
    let config = || {
        RelayApi::new(INGRESS)
            .admin_secret(ADMIN.into())
            .state_file(&path)
    };
    let api = api_with(config(), None, &clock);
    let issued = api.keys.issue(KeyRequest::new("bot").into()).await.unwrap();
    let key = issued.key.expose_secret().to_owned();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains(&key) && !text.contains(&key[15..]) && !text.contains(ADMIN));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    drop(api);
    let api = api_with(config(), None, &clock);
    let answer = call(&api, Method::GET, "/relay/v1/whoami", &key, "").await;
    assert_eq!(answer.body["id"], issued.info.id.as_str());
    api.keys.revoke(issued.info.id.clone()).await.unwrap();
    drop(api);
    let api = api_with(config(), None, &clock);
    assert_eq!(
        call(&api, Method::GET, "/relay/v1/whoami", &key, "")
            .await
            .status,
        403
    );
}

#[tokio::test]
async fn load_tidies_and_refuses_what_it_cannot_read() {
    let path = temp_file("load");
    let dir = path.parent().unwrap().to_path_buf();
    std::fs::write(dir.join(".state.json.tmp-left"), b"x").unwrap();
    std::fs::write(dir.join(".other.json.tmp-x"), b"x").unwrap();
    std::fs::write(&path, br#"{"version":1,"keys":[]}"#).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    let build = |p: &Path| {
        RelayApi::new(INGRESS)
            .state_file(p)
            .build_with(None, Arc::new(|| 0))
    };
    build(&path).unwrap();
    assert!(!dir.join(".state.json.tmp-left").exists());
    assert!(
        dir.join(".other.json.tmp-x").exists(),
        "another file's temp is left alone"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let digest = "ab".repeat(32);
    let key = |id: &str, sha: &str| {
        format!(
            r#"{{"id":"{id}","sha256":"{sha}","name":"","scope":{{}},"maxTargets":1,"expiresAt":null,"createdAt":1,"lastUsedAt":null}}"#
        )
    };
    for content in [
        "not json".to_owned(),
        r#"{"version":2,"keys":[]}"#.to_owned(),
        r#"{"version":1,"keys":[],"extra":1}"#.to_owned(),
        format!(r#"{{"version":1,"keys":[{}]}}"#, key("BAD", &digest)),
        format!(r#"{{"version":1,"keys":[{}]}}"#, key("abcdefgh23", "zz")),
        format!(
            r#"{{"version":1,"keys":[{},{}]}}"#,
            key("abcdefgh23", &digest),
            key("abcdefgh23", &digest)
        ),
    ] {
        std::fs::write(&path, &content).unwrap();
        let error = build(&path).unwrap_err().to_string();
        assert!(!error.contains(dir.to_str().unwrap()), "{error}");
    }
}

/// A state file with one field missing or unreadable is refused with that field's name and
/// where it is, never with what it holds.
#[tokio::test]
async fn a_state_file_error_names_the_field_and_not_its_value() {
    let path = temp_file("fields");
    let good = json!({
        "version": 1,
        "keys": [{
            "id": "abcdefgh23", "sha256": "ab".repeat(32), "name": "n", "scope": {},
            "maxTargets": 1, "expiresAt": null, "createdAt": 1, "lastUsedAt": null
        }],
        "targets": [{
            "id": "abcdefghabcdefgh", "url": "https://one.example/hook", "filter": {},
            "owner": "abcdefgh23", "slot": true, "paused": false, "createdAt": 1,
            "lastSuccessAt": null, "failingSince": null
        }]
    });
    let build = |content: &str| {
        std::fs::write(&path, content).unwrap();
        RelayApi::new(INGRESS)
            .state_file(&path)
            .build_with(None, Arc::new(|| 0))
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    build(&good.to_string()).unwrap();

    let secret = "s3cret-value";
    let cases = [
        ("keys", "sha256", "key 0"),
        ("keys", "id", "key 0"),
        ("keys", "name", "key 0"),
        ("keys", "scope", "key 0"),
        ("keys", "maxTargets", "key 0"),
        ("keys", "expiresAt", "key 0"),
        ("keys", "createdAt", "key 0"),
        ("targets", "id", "target 0"),
        ("targets", "url", "target 0"),
        ("targets", "filter", "target 0"),
        ("targets", "owner", "target 0"),
        ("targets", "paused", "target 0"),
        ("targets", "createdAt", "target 0"),
    ];
    for (list, field, place) in cases {
        let mut file = good.clone();
        file[list][0].as_object_mut().unwrap().remove(field);
        let error = build(&file.to_string()).unwrap_err();
        let named = format!("\"{field}\" is missing");
        assert!(error.contains(place) && error.contains(&named), "{error}");
    }
    let optional = [
        ("keys", "lastUsedAt", "key 0"),
        ("targets", "slot", "target 0"),
        ("targets", "lastSuccessAt", "target 0"),
        ("targets", "failingSince", "target 0"),
    ];
    for (list, field, place) in cases.into_iter().chain(optional) {
        let mut file = good.clone();
        // Of the wrong type for every field, the text ones too.
        file[list][0][field] = json!([secret]);
        let error = build(&file.to_string()).unwrap_err();
        let named = format!("\"{field}\" cannot be read");
        assert!(error.contains(place) && error.contains(&named), "{error}");
        assert!(!error.contains(secret), "{error}");
    }
    // Read, but out of its range or form.
    for (field, value) in [
        ("id", json!(secret)),
        ("sha256", json!(secret)),
        ("name", json!(secret.repeat(100))),
        ("maxTargets", json!(0)),
        ("expiresAt", json!(-7_654_321)),
        ("createdAt", json!(-7_654_321)),
        ("lastUsedAt", json!(-7_654_321)),
    ] {
        let mut file = good.clone();
        file["keys"][0][field] = value;
        let error = build(&file.to_string()).unwrap_err();
        assert!(error.contains(&format!("\"{field}\"")), "{error}");
        assert!(
            !error.contains(secret) && !error.contains("7654321"),
            "{error}"
        );
    }
    for (content, named) in [
        (r#"{"keys":[]}"#.to_owned(), "\"version\" is missing"),
        // Another version may have other fields: it is named, not they.
        (
            r#"{"version":2,"entries":["s3cret-value"]}"#.to_owned(),
            "version 2 is not 1",
        ),
        (
            r#"{"version":2,"keys":[{"id":7}],"more":1}"#.to_owned(),
            "version 2 is not 1",
        ),
        (r#"{"version":1}"#.to_owned(), "\"keys\" is missing"),
        (
            r#"{"version":"s3cret-value","keys":[]}"#.to_owned(),
            "\"version\" cannot be read",
        ),
        (
            r#"{"version":1,"keys":"s3cret-value"}"#.to_owned(),
            "\"keys\" cannot be read",
        ),
        (
            r#"{"version":1,"keys":["s3cret-value"]}"#.to_owned(),
            "key 0",
        ),
        (
            r#"{"version":1,"keys":[],"s3cret-value":1}"#.to_owned(),
            "does not know",
        ),
        (
            good.to_string().replace("\"name\"", "\"s3cret-value\""),
            "key 0",
        ),
        (r#"{"version":1,"version":1,"keys":[]}"#.to_owned(), "twice"),
        (r#"["s3cret-value"]"#.to_owned(), "not a JSON object"),
        ("s3cret-value".to_owned(), "not JSON"),
    ] {
        let error = build(&content).unwrap_err();
        assert!(error.contains(named), "{named}: {error}");
        assert!(!error.contains(secret), "{error}");
    }
}

#[tokio::test]
async fn expired_keys_are_dropped_at_load() {
    let path = temp_file("expired");
    let clock = TestClock::new();
    let config = || RelayApi::new(INGRESS).state_file(&path);
    let api = api_with(config(), None, &clock);
    let soon = jiff::Timestamp::from_second(clock.get() + 10).unwrap();
    api.keys
        .issue(KeyRequest::new("").expires_at(soon).into())
        .await
        .unwrap();
    api.keys.issue(KeyRequest::new("").into()).await.unwrap();
    drop(api);
    clock.advance(10);
    let api = api_with(config(), None, &clock);
    assert_eq!(api.keys.list().len(), 1);
}

#[tokio::test]
async fn a_failed_write_changes_nothing_and_is_500() {
    let path = temp_file("fail");
    let api = api(RelayApi::new(INGRESS)
        .admin_secret(ADMIN.into())
        .state_file(&path));
    let issued = api
        .keys
        .issue(KeyRequest::new("kept").into())
        .await
        .unwrap();
    let api = with_writer(api, failing_writer());
    let one = format!("/relay/v1/keys/{}", issued.info.id);
    for (method, path) in [
        (Method::POST, "/relay/v1/keys"),
        (Method::PATCH, one.as_str()),
        (Method::DELETE, one.as_str()),
    ] {
        let answer = call(&api, method.clone(), path, ADMIN, r#"{"name":"x"}"#).await;
        assert_eq!(
            (answer.status, code(&answer)),
            (500, "INTERNAL_ERROR"),
            "{method}"
        );
        assert!(!answer.body.to_string().contains("disk full"));
    }
    let keys = api.keys.list();
    assert_eq!(keys.len(), 1, "no key issued");
    assert_eq!(keys[0].name, "kept", "not renamed");
    let key = issued.key.expose_secret();
    assert_eq!(
        call(&api, Method::GET, "/relay/v1/whoami", key, "")
            .await
            .status,
        200,
        "the revoked key is back"
    );
}

/// A writer that waits at `gate` until the test lets it go, and fails while `fail` is
/// set; it counts its writes.
struct SlowWriter {
    /// While set, writes go through at once (the setup of a test).
    free: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: Mutex<bool>,
    released: std::sync::Condvar,
    fail: std::sync::atomic::AtomicBool,
    /// While set, a write panics.
    panic: std::sync::atomic::AtomicBool,
    writes: AtomicUsize,
    last: Mutex<Vec<u8>>,
}

impl SlowWriter {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            free: std::sync::atomic::AtomicBool::new(false),
            entered: tokio::sync::Notify::new(),
            release: Mutex::new(false),
            released: std::sync::Condvar::new(),
            fail: std::sync::atomic::AtomicBool::new(false),
            panic: std::sync::atomic::AtomicBool::new(false),
            writes: AtomicUsize::new(0),
            last: Mutex::new(Vec::new()),
        })
    }

    fn writer(self: &Arc<Self>) -> Writer {
        let this = Arc::clone(self);
        Arc::new(move |_: &Path, data: &[u8]| {
            assert!(!this.panic.load(Ordering::SeqCst), "the writer panics");
            if this.free.load(Ordering::SeqCst) {
                *this.last.lock().unwrap() = data.to_vec();
                return Ok(());
            }
            this.entered.notify_one();
            let mut open = this.release.lock().unwrap();
            while !*open {
                open = this.released.wait(open).unwrap();
            }
            *open = false;
            drop(open);
            this.writes.fetch_add(1, Ordering::SeqCst);
            if this.fail.load(Ordering::SeqCst) {
                return Err(WriteError::Failed(std::io::Error::other("disk full")));
            }
            *this.last.lock().unwrap() = data.to_vec();
            Ok(())
        })
    }

    fn open_once(&self) {
        *self.release.lock().unwrap() = true;
        self.released.notify_all();
    }

    fn saved_ids(&self) -> Vec<String> {
        let file: Value = serde_json::from_slice(&self.last.lock().unwrap()).unwrap();
        let mut ids: Vec<String> = file["keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k["id"].as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        ids
    }
}

fn slow_api(writer: &Arc<SlowWriter>, path: &Path) -> Arc<Api> {
    let api = api(RelayApi::new(INGRESS)
        .admin_secret(ADMIN.into())
        .state_file(path));
    Arc::new(with_writer(api, writer.writer()))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_revocation_takes_effect_before_the_file_is_written_and_checks_do_not_wait() {
    let path = temp_file("revoke-slow");
    let writer = SlowWriter::new();
    let api = slow_api(&writer, &path);
    let issue = tokio::spawn({
        let api = Arc::clone(&api);
        async move { api.keys.issue(KeyRequest::new("").into()).await }
    });
    writer.entered.notified().await;
    writer.open_once();
    let issued = issue.await.unwrap().unwrap();
    let key = issued.key.expose_secret().to_owned();

    let revoke = tokio::spawn({
        let api = Arc::clone(&api);
        let id = issued.info.id.clone();
        async move { api.keys.revoke(id).await }
    });
    writer.entered.notified().await;
    // The write hangs; the key is refused already, and a check does not wait for it.
    let answer = call(&api, Method::GET, "/relay/v1/whoami", &key, "").await;
    assert_eq!(answer.status, 403);
    assert_eq!(
        call(&api, Method::GET, "/relay/v1/whoami", ADMIN, "")
            .await
            .status,
        200
    );
    writer.open_once();
    revoke.await.unwrap().unwrap();
    assert_eq!(writer.saved_ids(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_update_leaves_nothing_to_the_next_change() {
    let path = temp_file("update-fail");
    let writer = SlowWriter::new();
    let api = slow_api(&writer, &path);
    let issue = {
        let api = Arc::clone(&api);
        tokio::spawn(async move { api.keys.issue(KeyRequest::new("old").into()).await })
    };
    writer.entered.notified().await;
    writer.open_once();
    let issued = issue.await.unwrap().unwrap();

    writer.fail.store(true, Ordering::SeqCst);
    let update = {
        let api = Arc::clone(&api);
        let id = issued.info.id.clone();
        tokio::spawn(async move {
            api.keys
                .update(id, KeyUpdate::new().name("new").into())
                .await
        })
    };
    writer.entered.notified().await;
    // A change queued behind the failing one.
    let second = {
        let api = Arc::clone(&api);
        tokio::spawn(async move { api.keys.issue(KeyRequest::new("second").into()).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    writer.open_once();
    assert!(matches!(update.await.unwrap(), Err(KeyError::State(_))));
    writer.fail.store(false, Ordering::SeqCst);
    writer.entered.notified().await;
    writer.open_once();
    let second = second.await.unwrap().unwrap();
    let saved: Value = serde_json::from_slice(&writer.last.lock().unwrap()).unwrap();
    let names: Vec<&str> = saved["keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"old") && names.contains(&"second") && !names.contains(&"new"));
    let mut want = vec![
        issued.info.id.as_str().to_owned(),
        second.info.id.as_str().to_owned(),
    ];
    want.sort();
    assert_eq!(writer.saved_ids(), want);
    assert_eq!(
        api.keys
            .list()
            .iter()
            .find(|k| k.id == issued.info.id)
            .unwrap()
            .name,
        "old"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_revocation_during_an_update_of_its_key_is_saved_after_it() {
    let path = temp_file("update-revoke");
    let writer = SlowWriter::new();
    let api = slow_api(&writer, &path);
    let issue = {
        let api = Arc::clone(&api);
        tokio::spawn(async move { api.keys.issue(KeyRequest::new("k").into()).await })
    };
    writer.entered.notified().await;
    writer.open_once();
    let issued = issue.await.unwrap().unwrap();
    let id = issued.info.id.clone();

    let update = {
        let api = Arc::clone(&api);
        let id = id.clone();
        tokio::spawn(async move {
            api.keys
                .update(id, KeyUpdate::new().max_targets(3).into())
                .await
        })
    };
    writer.entered.notified().await;
    let revoke = {
        let api = Arc::clone(&api);
        let id = id.clone();
        tokio::spawn(async move { api.keys.revoke(id).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Revoked in memory while the update's write hangs.
    assert!(api.keys.list().is_empty());
    writer.open_once();
    update.await.unwrap().unwrap();
    // The update's write held the key; the revocation's own write removes it.
    writer.entered.notified().await;
    writer.open_once();
    revoke.await.unwrap().unwrap();
    assert_eq!(writer.saved_ids(), Vec::<String>::new());
    assert_eq!(writer.writes.load(Ordering::SeqCst), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_revocation_finishes_when_its_caller_stops_waiting() {
    let path = temp_file("revoke-cancel");
    let writer = SlowWriter::new();
    let api = slow_api(&writer, &path);
    let issue = {
        let api = Arc::clone(&api);
        tokio::spawn(async move { api.keys.issue(KeyRequest::new("k").into()).await })
    };
    writer.entered.notified().await;
    writer.open_once();
    let issued = issue.await.unwrap().unwrap();
    let revoke = {
        let api = Arc::clone(&api);
        let id = issued.info.id.clone();
        tokio::spawn(async move { api.keys.revoke(id).await })
    };
    writer.entered.notified().await;
    revoke.abort();
    writer.open_once();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(writer.writes.load(Ordering::SeqCst), 2);
    assert_eq!(writer.saved_ids(), Vec::<String>::new());
}

#[tokio::test]
async fn an_update_keeps_the_key_working_and_its_fields() {
    let api = admin_api();
    let issued = api
        .keys
        .issue(KeyRequest::new("a").max_targets(4).into())
        .await
        .unwrap();
    let id = issued.info.id.clone();
    let info = api
        .keys
        .update(
            id.clone(),
            KeyFields {
                name: Some("b".into()),
                ..KeyFields::default()
            },
        )
        .await
        .unwrap();
    assert_eq!((info.name.as_str(), info.max_targets), ("b", 4));
    let key = issued.key.expose_secret();
    assert_eq!(
        call(&api, Method::GET, "/relay/v1/whoami", key, "")
            .await
            .body["name"],
        "b"
    );
    assert!(matches!(
        api.keys
            .update(KeyId::parse("zzzzzzzzzz").unwrap(), KeyFields::default())
            .await,
        Err(KeyError::NotFound)
    ));
}

// ---------------------------------------------------------------- account token
//
// These talk to a mock bank over the network, so they run on the real clock: the
// check's own clock is moved with `skip` instead of waiting for its intervals.

fn client_info(client_id: &str) -> Value {
    json!({"clientId": client_id, "name": "N", "permissions": "psfj", "accounts": [], "jars": []})
}

fn bank_client(server: &MockServer, token: &str) -> Client {
    Client::builder(token)
        .base_url(server.uri())
        .retry(monobank_core::RetryPolicy::none())
        .build()
        .unwrap()
}

async fn answers(server: &MockServer, token: &str, response: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path("/personal/client-info"))
        .and(header("x-token", token))
        .respond_with(response)
        .mount(server)
        .await;
}

async fn calls(server: &MockServer, token: &str) -> usize {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.headers.get("x-token").is_some_and(|v| v == token))
        .count()
}

/// An API that checks account tokens with `server`; its account is `c1`, read with the
/// owner's token.
async fn account_api(server: &MockServer) -> Api {
    answers(
        server,
        OWNER_TOKEN,
        ResponseTemplate::new(200).set_body_json(client_info("c1")),
    )
    .await;
    let owner = Arc::new(OwnerAccounts::new(bank_client(server, OWNER_TOKEN)));
    api_with(
        RelayApi::new(INGRESS)
            .admin_secret(ADMIN.into())
            .account_token_check(bank_client(server, "never-sent")),
        Some(owner),
        &TestClock::new(),
    )
}

fn set_check_timeout(api: &mut Api, timeout: Duration) {
    Arc::get_mut(api.check.as_mut().unwrap())
        .unwrap()
        .set_timeout(timeout);
}

fn skip(api: &Api, by: Duration) {
    api.check.as_ref().unwrap().skip(by);
}

async fn whoami_as(api: &Api, credential: &str) -> Answer {
    call(api, Method::GET, "/relay/v1/whoami", credential, "").await
}

#[tokio::test]
async fn the_account_token_is_checked_with_the_bank() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    answers(
        &server,
        "other-account",
        ResponseTemplate::new(200).set_body_json(client_info("c2")),
    )
    .await;
    let answer = whoami_as(&api, OWNER_TOKEN).await;
    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.body,
        json!({"kind":"account","id":"account","name":"account","scope":{},"maxTargets":1,"expiresAt":null})
    );
    let keys = call(&api, Method::GET, "/relay/v1/keys", OWNER_TOKEN, "").await;
    assert_eq!(keys.status, 200, "the account may manage keys");
    skip(&api, BANK_CHECK_INTERVAL);
    let answer = whoami_as(&api, "other-account").await;
    assert_eq!((answer.status, code(&answer)), (403, "FORBIDDEN"));
    assert_eq!(
        calls(&server, "never-sent").await,
        0,
        "the check client's token is never sent"
    );
}

#[tokio::test]
async fn without_the_check_the_account_token_is_refused() {
    let server = MockServer::start().await;
    let api = admin_api();
    assert_eq!(whoami_as(&api, OWNER_TOKEN).await.status, 403);
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn bank_checks_are_one_per_five_seconds_but_a_known_token_does_not_wait() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    answers(&server, "random-1", ResponseTemplate::new(401)).await;
    answers(&server, "random-2", ResponseTemplate::new(401)).await;
    assert_eq!(whoami_as(&api, OWNER_TOKEN).await.status, 200);
    let answer = whoami_as(&api, "random-1").await;
    assert_eq!((answer.status, code(&answer)), (503, "BANK_UNAVAILABLE"));
    assert_eq!(answer.headers["retry-after"], "5");
    assert_eq!(calls(&server, "random-1").await, 0);
    skip(&api, BANK_CHECK_INTERVAL);
    assert_eq!(whoami_as(&api, "random-2").await.status, 403);
    // The owner's kept answer is over; random-1 takes the relay's turn, and the owner,
    // remembered for a day, does not wait for the next one.
    skip(&api, ACCEPTED_FOR);
    assert_eq!(whoami_as(&api, "random-1").await.status, 403);
    assert_eq!(whoami_as(&api, OWNER_TOKEN).await.status, 200);
    skip(&api, KNOWN_FOR);
    assert_eq!(whoami_as(&api, "random-2").await.status, 403);
    let answer = whoami_as(&api, OWNER_TOKEN).await;
    assert_eq!(
        answer.status, 503,
        "after a day the owner waits like anyone"
    );
}

#[tokio::test]
async fn a_bank_refusal_forgets_an_accepted_token() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    answers(
        &server,
        "account-token",
        ResponseTemplate::new(200).set_body_json(client_info("c1")),
    )
    .await;
    assert_eq!(whoami_as(&api, "account-token").await.status, 200);
    server.reset().await;
    answers(&server, "account-token", ResponseTemplate::new(403)).await;
    skip(&api, ACCEPTED_FOR);
    assert_eq!(whoami_as(&api, "account-token").await.status, 403);
    let check = api.check.as_ref().unwrap();
    let digest = super::keys::sha256(b"account-token");
    let now = check.now_for_tests();
    assert!(!check.state().known().has(&digest, now));
}

#[tokio::test]
async fn a_bank_that_cannot_answer_is_asked_again_only_after_its_wait() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    answers(
        &server,
        "t",
        ResponseTemplate::new(429).insert_header("retry-after", "120"),
    )
    .await;
    let answer = whoami_as(&api, "t").await;
    assert_eq!((answer.status, code(&answer)), (503, "BANK_UNAVAILABLE"));
    assert_eq!(answer.headers["retry-after"], "120");
    skip(&api, Duration::from_secs(60));
    let answer = whoami_as(&api, "t").await;
    assert_eq!(answer.headers["retry-after"], "60");
    assert_eq!(calls(&server, "t").await, 1, "not asked during the wait");
    // Not a failed credential: an outage does not limit the address.
    for _ in 0..FAILURE_LIMIT {
        whoami_as(&api, "t").await;
    }
    assert_eq!(whoami_as(&api, ADMIN).await.status, 200);

    for (status, retry_after, want) in [
        (500, None, "5"),
        (503, Some("3600"), "300"),
        (404, None, "5"),
    ] {
        let credential = format!("t{status}");
        let mut response = ResponseTemplate::new(status);
        if let Some(value) = retry_after {
            response = response.insert_header("retry-after", value);
        }
        answers(&server, &credential, response).await;
        skip(&api, BANK_CHECK_INTERVAL);
        let answer = whoami_as(&api, &credential).await;
        assert_eq!(
            (answer.status, code(&answer)),
            (503, "BANK_UNAVAILABLE"),
            "{status}"
        );
        assert_eq!(answer.headers["retry-after"], want, "{status}");
    }
}

fn edge_block() -> ResponseTemplate {
    ResponseTemplate::new(403).set_body_raw(
        "<html><head><title>403 Forbidden</title></head><body>403 Forbidden</body></html>",
        "text/html",
    )
}

/// One byte order mark before the bank's JSON is skipped: client-info still names the
/// client, and a 403 is still the bank's refusal, not a page of its edge.
#[tokio::test]
async fn a_byte_order_mark_does_not_change_what_the_bank_says_of_a_token() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    let marked = |status: u16, body: &Value| {
        ResponseTemplate::new(status).set_body_raw(format!("\u{feff}{body}"), "application/json")
    };
    answers(&server, "good", marked(200, &client_info("c1"))).await;
    answers(&server, "other", marked(200, &client_info("c2"))).await;
    answers(
        &server,
        "refused",
        marked(403, &json!({"errorDescription": "no"})),
    )
    .await;
    assert_eq!(whoami_as(&api, "good").await.status, 200);
    let info = call(&api, Method::GET, "/personal/client-info", "good", "").await;
    assert_eq!((info.status, &info.body["clientId"]), (200, &json!("c1")));
    for token in ["other", "refused"] {
        skip(&api, BANK_CHECK_INTERVAL);
        let answer = whoami_as(&api, token).await;
        assert_eq!(
            (answer.status, code(&answer)),
            (403, "FORBIDDEN"),
            "{token}"
        );
        let check = api.check.as_ref().unwrap();
        assert_eq!(check.state().paused(check.now_for_tests()), None, "{token}");
    }
}

#[tokio::test]
async fn an_html_403_from_the_bank_is_an_outage_not_a_refusal() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    answers(
        &server,
        "known",
        ResponseTemplate::new(200).set_body_json(client_info("c1")),
    )
    .await;
    assert_eq!(whoami_as(&api, "known").await.status, 200);
    server.reset().await;
    answers(&server, "known", edge_block()).await;
    answers(&server, "fresh", edge_block()).await;

    // A token accepted earlier: 503 with the wait, and still remembered.
    skip(&api, ACCEPTED_FOR);
    let answer = whoami_as(&api, "known").await;
    assert_eq!((answer.status, code(&answer)), (503, "BANK_UNAVAILABLE"));
    assert_eq!(answer.headers["retry-after"], "5");
    let check = api.check.as_ref().unwrap();
    let known = super::keys::sha256(b"known");
    assert!(check.state().known().has(&known, check.now_for_tests()));

    // A new token: 503, not 403, and not kept as refused.
    skip(&api, BANK_CHECK_INTERVAL);
    let answer = whoami_as(&api, "fresh").await;
    assert_eq!((answer.status, code(&answer)), (503, "BANK_UNAVAILABLE"));
    let fresh = super::keys::sha256(b"fresh");
    let cached = check.state().cached(&fresh, check.now_for_tests());
    assert_eq!(
        cached.map(|(outcome, _)| outcome),
        Some(Outcome::Unavailable)
    );

    // No failed credential either: the address is not limited by the block.
    for _ in 0..2 * FAILURE_LIMIT {
        whoami_as(&api, "fresh").await;
    }
    assert_eq!(whoami_as(&api, ADMIN).await.status, 200);

    // The bank's ordinary JSON 403 still refuses.
    server.reset().await;
    answers(
        &server,
        "fresh",
        ResponseTemplate::new(403).set_body_json(json!({"errorDescription": "Unknown token"})),
    )
    .await;
    skip(&api, BANK_CHECK_INTERVAL);
    let answer = whoami_as(&api, "fresh").await;
    assert_eq!((answer.status, code(&answer)), (403, "FORBIDDEN"));
}

#[tokio::test]
async fn while_the_edge_blocks_the_relay_no_token_reaches_the_bank() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    for token in ["B", "C", "D"] {
        answers(
            &server,
            token,
            ResponseTemplate::new(200).set_body_json(client_info("c1")),
        )
        .await;
    }
    answers(
        &server,
        "A",
        edge_block().insert_header("retry-after", "30"),
    )
    .await;
    // C is remembered, but its kept answer is over; D's kept answer is fresh.
    assert_eq!(whoami_as(&api, "C").await.status, 200);
    skip(&api, ACCEPTED_FOR);
    assert_eq!(whoami_as(&api, "D").await.status, 200);
    server.reset().await;
    answers(
        &server,
        "A",
        edge_block().insert_header("retry-after", "30"),
    )
    .await;
    for token in ["B", "C", "D"] {
        answers(
            &server,
            token,
            ResponseTemplate::new(200).set_body_json(client_info("c1")),
        )
        .await;
    }

    skip(&api, BANK_CHECK_INTERVAL);
    let answer = whoami_as(&api, "A").await;
    assert_eq!((answer.status, code(&answer)), (503, "BANK_UNAVAILABLE"));
    assert_eq!(answer.headers["retry-after"], "30");
    // A kept answer needs no bank call, so it still holds.
    assert_eq!(whoami_as(&api, "D").await.status, 200);
    // A new token, and one remembered whose answer would need the bank: 503 at once,
    // with the time left.
    for token in ["B", "C"] {
        let answer = whoami_as(&api, token).await;
        assert_eq!(
            (answer.status, code(&answer)),
            (503, "BANK_UNAVAILABLE"),
            "{token}"
        );
        assert_eq!(answer.headers["retry-after"], "30", "{token}");
    }
    skip(&api, Duration::from_secs(10));
    assert_eq!(whoami_as(&api, "B").await.headers["retry-after"], "20");
    assert_eq!(calls(&server, "B").await, 0);
    assert_eq!(calls(&server, "C").await, 0);
    assert_eq!(calls(&server, "D").await, 0);
    assert_eq!(calls(&server, "A").await, 1);

    // Retry-After is the time left, rounded up to whole seconds, at least 1.
    skip(&api, Duration::from_millis(500));
    assert_eq!(whoami_as(&api, "B").await.headers["retry-after"], "20");
    skip(&api, Duration::from_millis(19_000));
    assert_eq!(whoami_as(&api, "C").await.headers["retry-after"], "1");
    assert_eq!(calls(&server, "B").await, 0);

    // After the wait the bank is asked again.
    skip(&api, Duration::from_millis(500));
    assert_eq!(whoami_as(&api, "B").await.status, 200);
    assert_eq!(calls(&server, "B").await, 1);
    assert_eq!(whoami_as(&api, "C").await.status, 200);
}

#[tokio::test]
async fn only_an_edge_block_pauses_the_relay() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    let json_403 = ResponseTemplate::new(403).set_body_json(json!({"errorDescription": "no"}));
    for (token, response) in [
        ("json-401", ResponseTemplate::new(401)),
        ("json-403", json_403),
        ("server-error", ResponseTemplate::new(500)),
        ("too-large", ResponseTemplate::new(431)),
    ] {
        answers(&server, token, response).await;
        skip(&api, BANK_CHECK_INTERVAL);
        whoami_as(&api, token).await;
        assert_eq!(calls(&server, token).await, 1, "{token}");
        let check = api.check.as_ref().unwrap();
        assert_eq!(check.state().paused(check.now_for_tests()), None, "{token}");
    }
    // Both halves of the page rule start it: an HTML type whatever the body, and a
    // body that is not JSON whatever the type. The token is remembered, so it needs no
    // turn, and the bank would be asked again only after the 5 s turn and the pause.
    for (token, response) in [
        (
            "html-type-json-body",
            ResponseTemplate::new(403).set_body_raw(r#"{"errorDescription":"no"}"#, "text/html"),
        ),
        (
            "plain-text-body",
            ResponseTemplate::new(403).set_body_raw("Forbidden", "text/plain"),
        ),
    ] {
        let server = MockServer::start().await;
        let api = account_api(&server).await;
        let ok = ResponseTemplate::new(200).set_body_json(client_info("c1"));
        answers(&server, "known", ok).await;
        assert_eq!(whoami_as(&api, "known").await.status, 200);
        skip(&api, ACCEPTED_FOR);
        answers(&server, token, response.insert_header("retry-after", "60")).await;
        assert_eq!(whoami_as(&api, token).await.status, 503, "{token}");
        skip(&api, BANK_CHECK_INTERVAL * 2);
        let answer = whoami_as(&api, "known").await;
        assert_eq!(answer.status, 503, "{token}");
        assert_eq!(answer.headers["retry-after"], "50", "{token}");
        assert_eq!(calls(&server, "known").await, 1, "{token}");
    }
    // Nor does a network error.
    let dead = Client::builder("x")
        .base_url("http://127.0.0.1:9")
        .retry(monobank_core::RetryPolicy::none())
        .build()
        .unwrap();
    let api = api_with(
        RelayApi::new(INGRESS)
            .account_token_check(dead)
            .account_client_id(ClientId::from("c1")),
        None,
        &TestClock::new(),
    );
    assert_eq!(whoami_as(&api, "t").await.status, 503);
    let check = api.check.as_ref().unwrap();
    assert_eq!(check.state().paused(check.now_for_tests()), None);
}

#[tokio::test]
async fn a_check_in_flight_keeps_its_answer_and_a_block_never_shortens_the_pause() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    let ok = || ResponseTemplate::new(200).set_body_json(client_info("c1"));
    let known = ["K1", "K2", "K3", "K4", "K5"];
    for token in known.iter().chain(&["N"]) {
        answers(&server, token, ok()).await;
    }
    // All K are remembered, with their kept answers over: they need no turn.
    for token in known {
        assert_eq!(whoami_as(&api, token).await.status, 200, "{token}");
        skip(&api, BANK_CHECK_INTERVAL);
    }
    skip(&api, ACCEPTED_FOR);
    server.reset().await;
    let slow = Duration::from_secs(2);
    answers(&server, "K1", ok().set_delay(slow)).await;
    answers(
        &server,
        "K2",
        edge_block()
            .insert_header("retry-after", "5")
            .set_delay(slow),
    )
    .await;
    answers(
        &server,
        "A",
        edge_block().insert_header("retry-after", "30"),
    )
    .await;
    answers(&server, "N", ok()).await;
    answers(&server, "K3", ResponseTemplate::new(500).set_delay(slow)).await;
    answers(
        &server,
        "K4",
        ResponseTemplate::new(200)
            .set_body_json(json!({"name": "N"}))
            .set_delay(slow),
    )
    .await;
    answers(&server, "K5", ResponseTemplate::new(401).set_delay(slow)).await;

    // The block comes only once all five requests have reached the bank, so each was
    // sent before the pause began, however slow the machine.
    let block_meanwhile = async {
        let sent = || async {
            let mut sent = 0;
            for token in known {
                sent += calls(&server, token).await;
            }
            sent
        };
        while sent().await < known.len() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        whoami_as(&api, "A").await
    };
    let (k1, k2, k3, k4, k5, a) = tokio::join!(
        whoami_as(&api, "K1"),
        whoami_as(&api, "K2"),
        whoami_as(&api, "K3"),
        whoami_as(&api, "K4"),
        whoami_as(&api, "K5"),
        block_meanwhile
    );
    assert_eq!(a.status, 503);
    // The clock runs in real time here, and the slow answers took 2 s of it: the
    // pause's time left is 30 s less that, never the 5 s of the answers' own waits.
    let pause_left = |answer: &Answer| {
        let seconds: u64 = answer.headers["retry-after"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((20..=30).contains(&seconds), "{seconds}");
    };
    // Sent before the pause began: its real answer.
    assert_eq!(k1.status, 200);
    // Its own block answer, which does not cut A's 30 s down to 5; it is told the
    // longer wait, the pause's.
    assert_eq!(k2.status, 503);
    pause_left(&k2);
    // A 5xx, or an answer without clientId, meets the pause: its time left, not 5 s.
    for (token, answer) in [("K3", &k3), ("K4", &k4)] {
        assert_eq!(answer.status, 503, "{token}");
        pause_left(answer);
    }
    // A real refusal still applies, and once kept it holds during the pause.
    assert_eq!(k5.status, 403);
    assert_eq!(whoami_as(&api, "K5").await.status, 403);
    assert_eq!(calls(&server, "K5").await, 1);
    let answer = whoami_as(&api, "N").await;
    assert_eq!(answer.status, 503);
    pause_left(&answer);
    assert_eq!(calls(&server, "N").await, 0);
}

#[tokio::test]
async fn retry_after_is_the_longer_of_the_tokens_hold_and_the_pause() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    answers(
        &server,
        "long",
        ResponseTemplate::new(429).insert_header("retry-after", "60"),
    )
    .await;
    answers(
        &server,
        "short",
        ResponseTemplate::new(429).insert_header("retry-after", "10"),
    )
    .await;
    answers(
        &server,
        "A",
        edge_block().insert_header("retry-after", "30"),
    )
    .await;
    assert_eq!(whoami_as(&api, "long").await.headers["retry-after"], "60");
    skip(&api, BANK_CHECK_INTERVAL);
    assert_eq!(whoami_as(&api, "short").await.headers["retry-after"], "10");
    skip(&api, BANK_CHECK_INTERVAL);
    assert_eq!(whoami_as(&api, "A").await.headers["retry-after"], "30");
    // Held 50 s more by its own 429: longer than the pause.
    assert_eq!(whoami_as(&api, "long").await.headers["retry-after"], "50");
    // Held 5 s more by its own 429, 30 s by the pause.
    assert_eq!(whoami_as(&api, "short").await.headers["retry-after"], "30");
    skip(&api, Duration::from_secs(1));
    assert_eq!(whoami_as(&api, "short").await.headers["retry-after"], "29");
    for token in ["long", "short", "A"] {
        assert_eq!(calls(&server, token).await, 1, "{token}");
    }
}

/// A rate limiter that never lets a call through.
struct Closed;

impl monobank_core::RateLimiter for Closed {
    fn acquire<'a>(
        &'a self,
        _: monobank_core::RateLimitContext<'a>,
    ) -> monobank_core::BoxFuture<'a, monobank_core::Result<()>> {
        Box::pin(std::future::pending())
    }
}

#[tokio::test]
async fn the_check_does_not_wait_for_the_clients_rate_limiter() {
    let server = MockServer::start().await;
    answers(
        &server,
        OWNER_TOKEN,
        ResponseTemplate::new(200).set_body_json(client_info("c1")),
    )
    .await;
    let limited = Client::builder("never-sent")
        .base_url(server.uri())
        .retry(monobank_core::RetryPolicy::none())
        .rate_limiter(Closed)
        .build()
        .unwrap();
    let api = api_with(
        RelayApi::new(INGRESS)
            .account_token_check(limited)
            .account_client_id(ClientId::from("c1")),
        None,
        &TestClock::new(),
    );
    let answer = tokio::time::timeout(Duration::from_secs(3), whoami_as(&api, OWNER_TOKEN))
        .await
        .expect("the check waited for the app's limiter");
    assert_eq!(answer.status, 200);
}

#[tokio::test]
async fn a_bank_timeout_and_a_missing_client_id_give_503() {
    let server = MockServer::start().await;
    let mut api = account_api(&server).await;
    set_check_timeout(&mut api, Duration::from_secs(1));
    answers(
        &server,
        "slow",
        ResponseTemplate::new(200).set_delay(Duration::from_secs(5)),
    )
    .await;
    answers(
        &server,
        "no-id",
        ResponseTemplate::new(200).set_body_json(json!({"name": "N"})),
    )
    .await;
    // The owner's id first, so the timeouts below are the bank call's.
    assert_eq!(whoami_as(&api, OWNER_TOKEN).await.status, 200);
    for credential in ["slow", "no-id"] {
        skip(&api, BANK_CHECK_INTERVAL);
        let answer = whoami_as(&api, credential).await;
        assert_eq!(
            (answer.status, code(&answer)),
            (503, "BANK_UNAVAILABLE"),
            "{credential}"
        );
        assert_eq!(answer.headers["retry-after"], "5");
        assert_eq!(calls(&server, credential).await, 1);
    }
}

#[tokio::test]
async fn the_client_id_set_and_the_owners_must_agree() {
    let server = MockServer::start().await;
    answers(
        &server,
        OWNER_TOKEN,
        ResponseTemplate::new(200).set_body_json(client_info("c1")),
    )
    .await;
    let config = |id: &str| {
        RelayApi::new(INGRESS)
            .account_token_check(bank_client(&server, "x"))
            .account_client_id(ClientId::from(id))
    };
    let owner = || {
        Some(Arc::new(OwnerAccounts::new(bank_client(
            &server,
            OWNER_TOKEN,
        ))))
    };
    let agrees = api_with(config("c1"), owner(), &TestClock::new());
    assert_eq!(whoami_as(&agrees, OWNER_TOKEN).await.status, 200);
    let differs = api_with(config("c9"), owner(), &TestClock::new());
    let answer = whoami_as(&differs, OWNER_TOKEN).await;
    assert_eq!((answer.status, code(&answer)), (503, "BANK_UNAVAILABLE"));
    // Without an owner, the id set is the account's.
    let alone = api_with(config("c1"), None, &TestClock::new());
    assert_eq!(whoami_as(&alone, OWNER_TOKEN).await.status, 200);
}

#[tokio::test]
async fn an_owner_that_cannot_be_read_gives_503() {
    let server = MockServer::start().await;
    answers(&server, OWNER_TOKEN, ResponseTemplate::new(500)).await;
    let owner = Arc::new(OwnerAccounts::new(bank_client(&server, OWNER_TOKEN)));
    let api = api_with(
        RelayApi::new(INGRESS).account_token_check(bank_client(&server, "x")),
        Some(owner),
        &TestClock::new(),
    );
    let answer = whoami_as(&api, "t").await;
    assert_eq!((answer.status, code(&answer)), (503, "BANK_UNAVAILABLE"));
}

#[tokio::test]
async fn the_owners_read_outlives_its_request() {
    let server = MockServer::start().await;
    answers(
        &server,
        OWNER_TOKEN,
        ResponseTemplate::new(200)
            .set_body_json(client_info("c1"))
            .set_delay(Duration::from_millis(300)),
    )
    .await;
    let owner = Arc::new(OwnerAccounts::new(bank_client(&server, OWNER_TOKEN)));
    let api = api_with(
        RelayApi::new(INGRESS).account_token_check(bank_client(&server, "x")),
        Some(Arc::clone(&owner)),
        &TestClock::new(),
    );
    let gave_up =
        tokio::time::timeout(Duration::from_millis(100), whoami_as(&api, OWNER_TOKEN)).await;
    assert!(gave_up.is_err());
    tokio::time::sleep(Duration::from_millis(500)).await;
    // No second read (the bank's minute has not passed), yet the id is known.
    assert_eq!(owner.client_id().await.as_deref(), Some("c1"));
    assert_eq!(calls(&server, OWNER_TOKEN).await, 1);
}

#[tokio::test(start_paused = true)]
async fn the_owners_read_is_bounded_by_five_seconds() {
    let server = MockServer::start().await;
    answers(
        &server,
        OWNER_TOKEN,
        ResponseTemplate::new(200)
            .set_body_json(client_info("c1"))
            .set_delay(Duration::from_secs(30)),
    )
    .await;
    let owner = Arc::new(OwnerAccounts::new(bank_client(&server, OWNER_TOKEN)));
    let started = Instant::now();
    assert_eq!(owner.client_id().await, None);
    assert!(started.elapsed() <= Duration::from_secs(6));
}

#[test]
fn a_dropped_attempt_holds_no_place_in_the_limit() {
    use super::credentials::Attempt;
    let limiter = Arc::new(Mutex::new(FailureLimiter::default()));
    for _ in 0..2 * FAILURE_LIMIT {
        let attempt = Attempt::begin(&limiter, "a".to_owned(), Instant::now()).unwrap();
        // A request cancelled during its check.
        drop(attempt);
    }
    assert_eq!(limiter.lock().unwrap().len(), 0);
}

// ---------------------------------------------------------------- a client that goes away
//
// A client that closes its connection makes the server drop the request's future. The
// bank call of the account check does not follow it: its answer counts for later checks
// exactly as if the client had stayed (#223; go-monobank-sdk #365, its
// `departed_test.go`, whose cases these follow).

const PEER: &str = "192.0.2.1";

/// Waits until the bank has been asked about `credential`.
async fn bank_reached(server: &MockServer, credential: &str) {
    while calls(server, credential).await == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Sends `credential` to `whoami` from [`PEER`] and drops the request once the bank has
/// the call, as a server does when its client goes away.
async fn leave_during_the_call(api: &Api, server: &MockServer, credential: &str) {
    let request = call_with(
        api,
        Method::GET,
        "/relay/v1/whoami",
        token(credential),
        "",
        Some(PEER),
    );
    tokio::select! {
        _ = request => panic!("answered before the bank did"),
        () = bank_reached(server, credential) => {}
    }
}

/// Waits until no check is in progress; panics after 10 s.
async fn checks_done(api: &Api) {
    let check = api.check.as_ref().unwrap();
    for _ in 0..1000 {
        if check.tokens_in_check() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("a check was still in progress after 10 s");
}

fn retry_after(answer: &Answer) -> Option<&str> {
    answer
        .headers
        .get("retry-after")
        .map(|value| value.to_str().unwrap())
}

/// How long the bank takes to answer in these tests.
const SLOW: Duration = Duration::from_millis(400);

#[tokio::test]
async fn the_answer_about_the_token_of_a_client_gone_is_kept() {
    struct Case {
        name: &'static str,
        bank: ResponseTemplate,
        /// The same token is checked again this long after the answer.
        after: u64,
        status: u16,
        retry_after: Option<&'static str>,
        /// The answer about a token never asked about then, if `after` passed the
        /// relay's turn: 503 only while every check is held back by a pause.
        other: Option<u16>,
    }
    let ok = |id: &str| ResponseTemplate::new(200).set_body_json(client_info(id));
    let status = |code: u16, retry_after: Option<&str>| {
        let response = ResponseTemplate::new(code);
        match retry_after {
            Some(value) => response.insert_header("retry-after", value),
            None => response,
        }
    };
    let cases = [
        Case {
            name: "accepted",
            bank: ok("c1"),
            after: 30,
            status: 200,
            retry_after: None,
            other: Some(403),
        },
        Case {
            name: "another account",
            bank: ok("c2"),
            after: 30,
            status: 403,
            retry_after: None,
            other: Some(403),
        },
        Case {
            name: "401",
            bank: status(401, None),
            after: 30,
            status: 403,
            retry_after: None,
            other: Some(403),
        },
        Case {
            name: "403",
            bank: status(403, None),
            after: 30,
            status: 403,
            retry_after: None,
            other: Some(403),
        },
        Case {
            name: "403 with a page",
            bank: edge_block().insert_header("retry-after", "60"),
            after: 30,
            status: 503,
            retry_after: Some("30"),
            other: Some(503),
        },
        Case {
            name: "429",
            bank: status(429, Some("60")),
            after: 30,
            status: 503,
            retry_after: Some("30"),
            other: Some(403),
        },
        Case {
            name: "429 for longer than the maximum",
            bank: status(429, Some("3600")),
            after: 30,
            status: 503,
            retry_after: Some("270"),
            other: Some(403),
        },
        Case {
            name: "500",
            bank: status(500, Some("60")),
            after: 30,
            status: 503,
            retry_after: Some("30"),
            other: Some(403),
        },
        Case {
            name: "500 without Retry-After",
            bank: status(500, None),
            after: 2,
            status: 503,
            retry_after: Some("3"),
            other: None,
        },
    ];
    for case in cases {
        let name = case.name;
        let server = MockServer::start().await;
        let api = account_api(&server).await;
        answers(&server, "t", case.bank.set_delay(SLOW)).await;
        answers(&server, "third", ResponseTemplate::new(401)).await;
        leave_during_the_call(&api, &server, "t").await;
        checks_done(&api).await;

        skip(&api, Duration::from_secs(case.after));
        let answer = whoami_as(&api, "t").await;
        assert_eq!(answer.status, case.status, "{name}");
        assert_eq!(retry_after(&answer), case.retry_after, "{name}");
        assert_eq!(
            calls(&server, "t").await,
            1,
            "{name}: the kept answer needs no call"
        );
        if let Some(other) = case.other {
            assert_eq!(whoami_as(&api, "third").await.status, other, "{name}");
            let asked = usize::from(other != 503);
            assert_eq!(calls(&server, "third").await, asked, "{name}");
        }
    }
}

/// The acceptance case of #223: a remembered token skips the relay's turn, so only its
/// own wait keeps it from the bank.
#[tokio::test]
async fn a_remembered_tokens_wait_is_kept_when_its_client_goes_away() {
    for (name, bank, timeout) in [
        ("500", ResponseTemplate::new(500).set_delay(SLOW), None),
        (
            "no answer within the check's timeout",
            ResponseTemplate::new(200).set_delay(Duration::from_secs(30)),
            Some(Duration::from_secs(1)),
        ),
    ] {
        let server = MockServer::start().await;
        let mut api = account_api(&server).await;
        if let Some(timeout) = timeout {
            set_check_timeout(&mut api, timeout);
        }
        answers(
            &server,
            "t",
            ResponseTemplate::new(200).set_body_json(client_info("c1")),
        )
        .await;
        assert_eq!(whoami_as(&api, "t").await.status, 200, "{name}");
        skip(&api, ACCEPTED_FOR);
        server.reset().await;
        answers(&server, "t", bank).await;
        leave_during_the_call(&api, &server, "t").await;
        checks_done(&api).await;

        let answer = whoami_as(&api, "t").await;
        assert_eq!(
            (answer.status, code(&answer)),
            (503, "BANK_UNAVAILABLE"),
            "{name}"
        );
        assert_eq!(retry_after(&answer), Some("5"), "{name}");
        skip(&api, Duration::from_secs(2));
        let answer = whoami_as(&api, "t").await;
        assert_eq!(retry_after(&answer), Some("3"), "{name}");
        assert_eq!(calls(&server, "t").await, 1, "{name}: no second call");
        assert_eq!(api.check.as_ref().unwrap().tokens_in_check(), 0, "{name}");
    }
}

#[tokio::test]
async fn a_check_waiting_behind_a_client_gone_gets_its_answer() {
    for (name, bank, status, wait) in [
        (
            "accepted",
            ResponseTemplate::new(200).set_body_json(client_info("c1")),
            200,
            None,
        ),
        (
            "429",
            ResponseTemplate::new(429).insert_header("retry-after", "60"),
            503,
            Some("60"),
        ),
    ] {
        let server = MockServer::start().await;
        let api = account_api(&server).await;
        answers(&server, "t", bank.set_delay(SLOW)).await;
        let mut first = Box::pin(call_with(
            &api,
            Method::GET,
            "/relay/v1/whoami",
            token("t"),
            "",
            Some(PEER),
        ));
        tokio::select! {
            _ = &mut first => panic!("{name}: answered before the bank did"),
            () = bank_reached(&server, "t") => {}
        }
        let mut second = Box::pin(whoami_as(&api, "t"));
        // Polled once by hand: it reaches the token's turn, held by the first, and waits.
        let waiting = std::future::poll_fn(|cx| {
            std::task::Poll::Ready(second.as_mut().poll(cx).is_pending())
        })
        .await;
        assert!(
            waiting,
            "{name}: the second check did not wait for the first"
        );
        // The first client goes away.
        drop(first);
        let answer = second.await;
        assert_eq!(answer.status, status, "{name}");
        assert_eq!(retry_after(&answer), wait, "{name}");
        assert_eq!(calls(&server, "t").await, 1, "{name}");
    }
}

#[tokio::test]
async fn only_a_refusal_of_a_client_gone_counts_as_a_failed_credential() {
    for (name, bank, failed) in [
        (
            "accepted",
            ResponseTemplate::new(200).set_body_json(client_info("c1")),
            false,
        ),
        (
            "another account",
            ResponseTemplate::new(200).set_body_json(client_info("c2")),
            true,
        ),
        ("401", ResponseTemplate::new(401), true),
        ("403", ResponseTemplate::new(403), true),
        (
            "429",
            ResponseTemplate::new(429).insert_header("retry-after", "60"),
            false,
        ),
    ] {
        let server = MockServer::start().await;
        let api = account_api(&server).await;
        answers(&server, "t", bank.set_delay(SLOW)).await;
        leave_during_the_call(&api, &server, "t").await;
        checks_done(&api).await;
        assert_eq!(
            api.failures.lock().unwrap().failures_of(PEER),
            usize::from(failed),
            "{name}: counted once, or not at all"
        );
    }
}

#[tokio::test]
async fn a_client_gone_before_the_call_starts_none_and_takes_no_turn() {
    let server = MockServer::start().await;
    answers(
        &server,
        OWNER_TOKEN,
        ResponseTemplate::new(200)
            .set_body_json(client_info("c1"))
            .set_delay(SLOW),
    )
    .await;
    answers(
        &server,
        "t",
        ResponseTemplate::new(200).set_body_json(client_info("c1")),
    )
    .await;
    let owner = Arc::new(OwnerAccounts::new(bank_client(&server, OWNER_TOKEN)));
    let api = api_with(
        RelayApi::new(INGRESS).account_token_check(bank_client(&server, "x")),
        Some(Arc::clone(&owner)),
        &TestClock::new(),
    );
    // Gone while the owner's clientId is read, before the bank is asked about `t`.
    let request = call_with(
        &api,
        Method::GET,
        "/relay/v1/whoami",
        token("t"),
        "",
        Some(PEER),
    );
    tokio::select! {
        _ = request => panic!("answered before the owner's read"),
        () = bank_reached(&server, OWNER_TOKEN) => {}
    }
    assert_eq!(owner.client_id().await.as_deref(), Some("c1"));
    checks_done(&api).await;
    assert_eq!(calls(&server, "t").await, 0, "no call for nobody");
    assert!(!api.failures.lock().unwrap().holds(PEER));
    // The relay's turn is still free: the next check asks the bank at once.
    assert_eq!(whoami_as(&api, "t").await.status, 200);
}

// A value that cannot be a monobank token is refused without asking the bank; the rule is
// shared with go-monobank-sdk: at most 128 bytes, each from `A-Z a-z 0-9 - _ . ~ + / =`.

#[test]
fn which_bytes_can_be_in_a_token() {
    let allowed: Vec<u8> = (b'A'..=b'Z')
        .chain(b'a'..=b'z')
        .chain(b'0'..=b'9')
        .chain(*b"-_.~+/=")
        .collect();
    assert_eq!(allowed.len(), 69);
    for byte in 0..=u8::MAX {
        let want = allowed.contains(&byte);
        assert_eq!(can_be_token(&[byte]), want, "{byte:#04x}");
        assert_eq!(
            can_be_token(&[b'a', byte, b'b']),
            want,
            "{byte:#04x} inside"
        );
    }
    for sample in [
        "a<b", "a,b", "a b", " ab", "ab ", "\tab", "ab\t", "a\u{e9}b",
    ] {
        assert!(!can_be_token(sample.as_bytes()), "{sample:?}");
    }
    assert!(!can_be_token(b""));
}

#[test]
fn a_token_has_at_most_128_bytes() {
    assert!(can_be_token("a".repeat(128).as_bytes()));
    assert!(!can_be_token("a".repeat(129).as_bytes()));
    assert!(can_be_token(
        "aZ09-_.~+/=".repeat(12).get(..128).unwrap().as_bytes()
    ));
}

/// An API whose account check asks a bank that accepts any token.
async fn any_token_api(server: &MockServer, admin: &str) -> Api {
    Mock::given(method("GET"))
        .and(path("/personal/client-info"))
        .respond_with(ResponseTemplate::new(200).set_body_json(client_info("c1")))
        .mount(server)
        .await;
    api_with(
        RelayApi::new(INGRESS)
            .admin_secret(admin.into())
            .account_token_check(bank_client(server, "never-sent"))
            .account_client_id(ClientId::from("c1")),
        None,
        &TestClock::new(),
    )
}

#[tokio::test]
async fn each_allowed_character_alone_is_asked_about() {
    let server = MockServer::start().await;
    let api = any_token_api(&server, ADMIN).await;
    let allowed = (b'A'..=b'Z')
        .chain(b'a'..=b'z')
        .chain(b'0'..=b'9')
        .chain(*b"-_.~+/=");
    for byte in allowed {
        let token = char::from(byte).to_string();
        skip(&api, BANK_CHECK_INTERVAL);
        assert_eq!(whoami_as(&api, &token).await.status, 200, "{token}");
        assert_eq!(calls(&server, &token).await, 1, "{token}");
    }
    let longest = "a".repeat(128);
    skip(&api, BANK_CHECK_INTERVAL);
    assert_eq!(whoami_as(&api, &longest).await.status, 200);
    assert_eq!(calls(&server, &longest).await, 1);
}

#[tokio::test]
async fn a_value_that_cannot_be_a_token_is_refused_without_asking_the_bank() {
    let server = MockServer::start().await;
    let api = any_token_api(&server, ADMIN).await;
    let refused = ["a<b", "a,b", "a b", &"a".repeat(129)].map(str::to_owned);
    for value in &refused {
        skip(&api, BANK_CHECK_INTERVAL);
        let answer = whoami_as(&api, value).await;
        assert_eq!(
            (answer.status, code(&answer)),
            (403, "FORBIDDEN"),
            "{value}"
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
    let check = api.check.as_ref().unwrap();
    assert_eq!(check.state().cache_len(), 0);
    // Each counts as one failed credential: the limit is reached after exactly
    // FAILURE_LIMIT of them.
    for n in refused.len()..FAILURE_LIMIT {
        assert_eq!(whoami_as(&api, "a,b").await.status, 403, "{n}");
    }
    let answer = whoami_as(&api, "a,b").await;
    assert_eq!((answer.status, code(&answer)), (429, "RATE_LIMITED"));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn the_admin_secret_is_tried_first_whatever_its_characters() {
    let odd = "an admin secret with a,b and a<b in it";
    let long = "s".repeat(200);
    for admin in [odd, long.as_str()] {
        let server = MockServer::start().await;
        let api = any_token_api(&server, admin).await;
        let answer = whoami_as(&api, admin).await;
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body["kind"], "admin", "{admin}");
        assert!(server.received_requests().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_value_that_cannot_be_a_token_leaves_the_check_as_it_is() {
    let server = MockServer::start().await;
    let api = any_token_api(&server, ADMIN).await;
    // A token accepted and remembered, then the bank unavailable for 30 s: its 403
    // here is not an answer of its API.
    assert_eq!(whoami_as(&api, "known").await.status, 200);
    Mock::given(method("GET"))
        .and(path("/personal/client-info"))
        .and(header("x-token", "other"))
        .respond_with(
            ResponseTemplate::new(403)
                .set_body_raw("Forbidden", "text/plain")
                .insert_header("retry-after", "30"),
        )
        .with_priority(1)
        .mount(&server)
        .await;
    skip(&api, BANK_CHECK_INTERVAL);
    assert_eq!(whoami_as(&api, "other").await.status, 503);
    let check = api.check.as_ref().unwrap();
    let before = check.state().clone();
    let calls_before = server.received_requests().await.unwrap().len();

    // While the bank is unavailable such a value is still refused, not told to wait.
    for value in ["a<b", "a,b", "a b"] {
        let answer = whoami_as(&api, value).await;
        assert_eq!(
            (answer.status, code(&answer)),
            (403, "FORBIDDEN"),
            "{value}"
        );
    }
    assert_eq!(*check.state(), before, "the check's state is as it was");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        calls_before
    );
}

#[tokio::test]
async fn a_value_that_cannot_be_a_token_takes_no_turn_with_the_bank() {
    let server = MockServer::start().await;
    let api = any_token_api(&server, ADMIN).await;
    let check = api.check.as_ref().unwrap();
    let before = check.state().clone();
    assert_eq!(whoami_as(&api, "a,b").await.status, 403);
    assert_eq!(*check.state(), before);
    // The next token is asked about at once: the turn of one call per 5 s is still free.
    assert_eq!(whoami_as(&api, "t").await.status, 200);
    assert_eq!(calls(&server, "t").await, 1);
}

#[tokio::test]
async fn a_value_that_cannot_be_a_token_makes_no_owner_read() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    assert_eq!(whoami_as(&api, "a,b").await.status, 403);
    assert!(server.received_requests().await.unwrap().is_empty());
}

// ---------------------------------------------------------------- targets over HTTP
//
// The cases follow go-monobank-sdk's targets_test.go (#246) and the slot rules of
// plans/webhook-relay.md.

use super::super::deliver::{GetFailure, Outcome as Sent};
use super::super::{Relay, Sender, TargetUrl as Url};

const HOOK_BODY: &str = r#"{"webHookUrl":"https://tickets.example/hook"}"#;

/// Validation `GET`s seen by a fake client: `/bad` answers 302, anything else 200.
/// Deliveries answer `deliver`.
fn fake_targets(api: &mut Api, deliver: Sent) -> Arc<AtomicUsize> {
    let gets = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&gets);
    let sender = Sender::FakeGet(
        Arc::new(move |_url: &Url, _forward: &super::super::Forward| {
            Box::pin(async move { deliver })
        }),
        Arc::new(move |url: &Url| {
            seen.fetch_add(1, Ordering::SeqCst);
            let bad = url.raw().ends_with("/bad");
            Box::pin(async move { if bad { Err(GetFailure::Failed) } else { Ok(()) } })
        }),
    );
    api.strict = sender.clone();
    api.privileged = sender;
    gets
}

async fn issue_for_target(api: &Api, max_targets: u32) -> String {
    let request = KeyRequest::new("desk")
        .scope(Filter::default().accounts(["jar"]))
        .max_targets(max_targets);
    let issued = api.keys.issue(request.into()).await.unwrap();
    issued.key.expose_secret().to_owned()
}

fn targets_of(answer: &Answer) -> Vec<Value> {
    answer.body["targets"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[tokio::test]
async fn target_slots_follow_the_protocol() {
    let mut api = admin_api();
    let gets = fake_targets(&mut api, Sent::Delivered);
    let key = issue_for_target(&api, 2).await;
    let other = issue_for_target(&api, 1).await;
    let post = |body: &'static str| {
        let (api, key) = (&api, key.clone());
        async move { call(api, Method::POST, "/personal/webhook", &key, body).await }
    };
    for (body, want) in [
        ("{}", "BAD_REQUEST"),
        (r#"{"webHookUrl":"","webHookUrl":""}"#, "BAD_REQUEST"),
        (r#"{"webHookUrl":1}"#, "BAD_REQUEST"),
        (
            r#"{"webHookUrl":"http://private"}"#,
            "TARGET_ADDRESS_FORBIDDEN",
        ),
        (
            r#"{"webHookUrl":"https://127.0.0.1"}"#,
            "TARGET_ADDRESS_FORBIDDEN",
        ),
        (
            r#"{"webHookUrl":"https://relay.example/mono/hook"}"#,
            "TARGET_ADDRESS_FORBIDDEN",
        ),
        (
            r#"{"webHookUrl":"https://tickets.example/bad"}"#,
            "TARGET_CHECK_FAILED",
        ),
        (
            r#"{"webHookUrl":"https://tickets.example","filter":{"unknown":1}}"#,
            "BAD_FILTER",
        ),
        (
            r#"{"webHookUrl":"https://tickets.example","filter":{"accounts":["other"]}}"#,
            "OUT_OF_SCOPE",
        ),
        (
            r#"{"webHookUrl":"https://tickets.example","url":"x"}"#,
            "BAD_REQUEST",
        ),
    ] {
        assert_eq!(code(&post(body).await), want, "{body}");
    }
    let first = post(
        r#"{"webHookUrl":"https://TICKETS.example:443/hook","filter":{"direction":"credit"}}"#,
    )
    .await;
    assert_eq!(
        (first.status, &first.body),
        (200, &Value::Null),
        "200 with no body, as the bank"
    );
    // The same URL again, with no filter: the filter stays and no GET is sent (two slots).
    assert_eq!(post(HOOK_BODY).await.status, 200);
    assert_eq!(
        gets.load(Ordering::SeqCst),
        2,
        "/bad and the first registration"
    );
    assert_eq!(
        post(r#"{"webHookUrl":"https://two.example/"}"#)
            .await
            .status,
        200
    );
    assert_eq!(
        code(&post(r#"{"webHookUrl":"https://three.example/"}"#).await),
        "KEY_FULL"
    );

    let theirs = call(&api, Method::GET, "/relay/v1/targets", &other, "").await;
    assert_eq!(theirs.body, json!({"targets": []}));
    let mine = call(&api, Method::GET, "/relay/v1/targets", &key, "").await;
    let list = targets_of(&mine);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["filter"], json!({"direction": "credit"}));
    assert_eq!(
        list[0]["url"], "https://TICKETS.example:443/hook",
        "the URL as it was sent"
    );
    let key_id = &key[4..14];
    assert_eq!(list[0]["owner"], key_id);
    assert_eq!(list[0]["paused"], false);
    assert!(
        list[0].get("slot").is_none(),
        "slot is not part of the protocol"
    );
    for field in [
        "createdAt",
        "lastSuccessAt",
        "failingSince",
        "queued",
        "dropped",
    ] {
        assert!(list[0].get(field).is_some(), "{field}");
    }
    let id = list[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(id.len(), 16);
    let path = format!("/relay/v1/targets/{id}");

    let answer = call(&api, Method::POST, "/relay/v1/targets", &key, "{}").await;
    assert_eq!(
        (answer.status, code(&answer)),
        (403, "FORBIDDEN"),
        "keys take slots only"
    );
    assert_eq!(
        call(&api, Method::DELETE, &path, &other, "").await.status,
        404
    );
    let answer = call(
        &api,
        Method::PATCH,
        &path,
        &key,
        r#"{"filter":{"accounts":["other"]}}"#,
    )
    .await;
    assert_eq!((answer.status, code(&answer)), (403, "OUT_OF_SCOPE"));
    let answer = call(&api, Method::PATCH, &path, &key, r#"{"paused":1}"#).await;
    assert_eq!((answer.status, code(&answer)), (400, "BAD_REQUEST"));
    let paused = call(&api, Method::PATCH, &path, &key, r#"{"paused":true}"#).await;
    assert_eq!(paused.status, 200);
    assert_eq!(paused.body["paused"], true);
    assert_eq!(paused.body["filter"], json!({"direction": "credit"}));
    assert_eq!(
        call(&api, Method::DELETE, &path, ADMIN, "").await.status,
        204
    );
    assert_eq!(post(r#"{"webHookUrl":""}"#).await.status, 200);
    assert!(api.registrations(true).is_empty());
}

#[tokio::test]
async fn one_slot_is_replaced_as_at_the_bank_and_read_back_in_client_info() {
    let mut api = admin_api();
    let gets = fake_targets(&mut api, Sent::Delivered);
    let key = issue_for_target(&api, 1).await;
    for url in [
        "https://tickets.example/hook",
        "https://second.example/hook",
        "https://second.example/hook",
    ] {
        let body = format!(r#"{{"webHookUrl":"{url}"}}"#);
        assert_eq!(
            call(&api, Method::POST, "/personal/webhook", &key, &body)
                .await
                .status,
            200
        );
        let info = call(&api, Method::GET, "/personal/client-info", &key, "").await;
        assert_eq!(
            info.body,
            json!({"clientId": &key[4..14], "name": "desk", "webHookUrl": url, "permissions": "", "accounts": [], "jars": []})
        );
    }
    assert_eq!(
        gets.load(Ordering::SeqCst),
        3,
        "one slot is validated again each time, as the bank does"
    );
    assert_eq!(api.registrations(true).len(), 1);
    assert_eq!(
        call(
            &api,
            Method::POST,
            "/personal/webhook",
            &key,
            r#"{"webHookUrl":""}"#
        )
        .await
        .status,
        200
    );
    let info = call(&api, Method::GET, "/personal/client-info", &key, "").await;
    assert_eq!(info.body["webHookUrl"], "");
    let admin = call(&api, Method::GET, "/personal/client-info", ADMIN, "").await;
    assert_eq!(admin.body["clientId"], "admin");
    assert_eq!(admin.body["name"], "admin");
}

#[tokio::test]
async fn the_account_has_one_slot_and_more_targets_and_its_own_client_info() {
    let server = MockServer::start().await;
    let mut api = account_api(&server).await;
    fake_targets(&mut api, Sent::Delivered);
    assert_eq!(
        call(
            &api,
            Method::POST,
            "/personal/webhook",
            OWNER_TOKEN,
            HOOK_BODY
        )
        .await
        .status,
        200
    );
    let extra = call(
        &api,
        Method::POST,
        "/relay/v1/targets",
        OWNER_TOKEN,
        r#"{"url":"https://extra.example/"}"#,
    )
    .await;
    assert_eq!(extra.status, 200);
    assert_eq!(extra.body["owner"], "account");
    assert_eq!(extra.body["url"], "https://extra.example/");
    let before = calls(&server, OWNER_TOKEN).await;
    let info = call(&api, Method::GET, "/personal/client-info", OWNER_TOKEN, "").await;
    assert_eq!(info.status, 200);
    assert_eq!(
        info.body,
        json!({"clientId": "c1", "name": "N", "permissions": "psfj", "accounts": [], "jars": [], "webHookUrl": "https://tickets.example/hook"})
    );
    // The check of the first request kept the bank's answer: within 60 s it is the
    // profile, with no call of its own.
    assert_eq!(
        calls(&server, OWNER_TOKEN).await,
        before,
        "the profile kept from the check"
    );
    assert_eq!(
        call(
            &api,
            Method::POST,
            "/personal/webhook",
            OWNER_TOKEN,
            r#"{"webHookUrl":""}"#
        )
        .await
        .status,
        200
    );
    assert_eq!(api.registrations(true).len(), 1, "only the slot is emptied");
    let admin = call(&api, Method::GET, "/personal/client-info", ADMIN, "").await;
    assert!(
        !admin.body.to_string().contains("c1"),
        "the admin sees no personal data"
    );
    let answer = call(
        &api,
        Method::POST,
        "/relay/v1/targets",
        OWNER_TOKEN,
        r#"{"url":""}"#,
    )
    .await;
    assert_eq!(
        answer.body["errText"],
        "the field \"url\" is missing or empty"
    );
}

#[tokio::test]
async fn the_banks_profile_lives_shorter_than_the_tokens_acceptance() {
    let server = MockServer::start().await;
    let api = account_api(&server).await;
    assert_eq!(
        call(&api, Method::GET, "/personal/client-info", OWNER_TOKEN, "")
            .await
            .status,
        200
    );
    let after_first = calls(&server, OWNER_TOKEN).await;
    skip(&api, Duration::from_secs(61));
    assert_eq!(
        call(&api, Method::GET, "/relay/v1/targets", OWNER_TOKEN, "")
            .await
            .status,
        200
    );
    assert_eq!(
        calls(&server, OWNER_TOKEN).await,
        after_first,
        "still accepted: no call"
    );
    assert_eq!(
        call(&api, Method::GET, "/personal/client-info", OWNER_TOKEN, "")
            .await
            .status,
        200
    );
    assert_eq!(
        calls(&server, OWNER_TOKEN).await,
        after_first + 1,
        "the profile is read again"
    );
}

#[tokio::test]
async fn a_key_revoked_during_validation_gets_no_target() {
    let mut api = admin_api();
    let key = issue_for_target(&api, 1).await;
    let id = KeyId::parse(&key[4..14]).unwrap();
    let keys = Arc::clone(&api.keys);
    let sender = Sender::FakeGet(
        Arc::new(|_url: &Url, _forward: &super::super::Forward| {
            Box::pin(async { Sent::Delivered })
        }),
        Arc::new(move |_url: &Url| {
            let (keys, id) = (Arc::clone(&keys), id.clone());
            Box::pin(async move {
                keys.revoke(id).await.unwrap();
                Ok(())
            })
        }),
    );
    api.strict = sender;
    let answer = call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY).await;
    assert_eq!(answer.status, 403);
    assert!(api.registrations(false).is_empty());
}

#[tokio::test]
async fn validation_gets_are_limited_per_owner() {
    let mut api = admin_api();
    fake_targets(&mut api, Sent::Delivered);
    for n in 0..10 {
        let body = format!(r#"{{"url":"https://t{n}.example/"}}"#);
        assert_eq!(
            call(&api, Method::POST, "/relay/v1/targets", ADMIN, &body)
                .await
                .status,
            200,
            "{n}"
        );
    }
    let answer = call(
        &api,
        Method::POST,
        "/relay/v1/targets",
        ADMIN,
        r#"{"url":"https://t10.example/"}"#,
    )
    .await;
    assert_eq!((answer.status, code(&answer)), (429, "RATE_LIMITED"));
    assert!(answer.headers.contains_key("retry-after"));
    let key = issue_for_target(&api, 1).await;
    assert_eq!(
        call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY)
            .await
            .status,
        200,
        "another owner"
    );
}

#[tokio::test]
async fn the_relay_holds_at_most_max_targets() {
    let mut api = api(RelayApi::new(INGRESS)
        .admin_secret(ADMIN.into())
        .max_targets(1));
    fake_targets(&mut api, Sent::Delivered);
    assert_eq!(
        call(
            &api,
            Method::POST,
            "/relay/v1/targets",
            ADMIN,
            r#"{"url":"https://a.example/"}"#
        )
        .await
        .status,
        200
    );
    let answer = call(
        &api,
        Method::POST,
        "/relay/v1/targets",
        ADMIN,
        r#"{"url":"https://b.example/"}"#,
    )
    .await;
    assert_eq!((answer.status, code(&answer)), (409, "TOO_MANY_TARGETS"));
}

#[tokio::test]
async fn a_key_target_whose_host_resolves_to_a_private_address_is_refused() {
    // The real client: `localhost` passes the URL rules as a name, and its address does
    // not. Nothing leaves the machine.
    let api = admin_api();
    let key = issue_for_target(&api, 1).await;
    let answer = call(
        &api,
        Method::POST,
        "/personal/webhook",
        &key,
        r#"{"webHookUrl":"https://localhost:8443/hook"}"#,
    )
    .await;
    // An HTTP client without TLS refuses `https` before it resolves the name, so the
    // target fails its check instead. Another crate in the same build may turn TLS on,
    // so without these features either code is right: the target is refused.
    assert_eq!(answer.status, 422);
    if cfg!(any(feature = "rustls", feature = "native-tls")) {
        assert_eq!(code(&answer), "TARGET_ADDRESS_FORBIDDEN");
    } else {
        assert!(["TARGET_ADDRESS_FORBIDDEN", "TARGET_CHECK_FAILED"].contains(&code(&answer)));
    }
}

#[tokio::test]
async fn targets_survive_a_restart_and_a_failed_write_changes_nothing() {
    let path = temp_file("targets");
    let clock = TestClock::new();
    let config = || {
        RelayApi::new(INGRESS)
            .admin_secret(ADMIN.into())
            .state_file(&path)
    };
    let mut api = api_with(config(), None, &clock);
    fake_targets(&mut api, Sent::Delivered);
    let key = issue_for_target(&api, 1).await;
    assert_eq!(
        call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY)
            .await
            .status,
        200
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("https://tickets.example/hook"),
        "the file keeps the full URL"
    );

    drop(api);
    let mut api = api_with(config(), None, &clock);
    let targets = api.registrations(true);
    assert_eq!(targets.len(), 1);
    let id = targets[0].target.id().clone();
    fake_targets(&mut api, Sent::Delivered);
    let api = with_writer(api, failing_writer());
    for path in ["bad", "replacement"] {
        let body = format!(r#"{{"webHookUrl":"https://two.example/{path}"}}"#);
        let answer = call(&api, Method::POST, "/personal/webhook", &key, &body).await;
        assert!(answer.status >= 400, "{path}");
        let kept = api.registrations(true);
        assert_eq!(kept[0].target.url().raw(), "https://tickets.example/hook");
        assert_eq!(kept[0].target.id(), &id);
    }

    drop(api);
    let api = api_with(config(), None, &clock);
    api.keys
        .revoke(KeyId::parse(&key[4..14]).unwrap())
        .await
        .unwrap();
    assert!(
        api.registrations(false).is_empty(),
        "a revoked key's targets go with it"
    );
    drop(api);
    assert!(
        api_with(config(), None, &clock)
            .registrations(false)
            .is_empty()
    );
}

#[tokio::test]
async fn a_stored_target_the_options_no_longer_allow_is_held_back() {
    let path = temp_file("held-back");
    let clock = TestClock::new();
    let mut api = api_with(
        RelayApi::new(INGRESS)
            .admin_secret(ADMIN.into())
            .state_file(&path),
        None,
        &clock,
    );
    fake_targets(&mut api, Sent::Delivered);
    assert_eq!(
        call(
            &api,
            Method::POST,
            "/relay/v1/targets",
            ADMIN,
            r#"{"url":"https://a.example/"}"#
        )
        .await
        .status,
        200
    );
    let key = issue_for_target(&api, 1).await;
    drop(api);
    // Without the admin secret, the admin's target is held back, and listed paused.
    let api = api_with(RelayApi::new(INGRESS).state_file(&path), None, &clock);
    let targets = api.registrations(true);
    assert_eq!(targets.len(), 1);
    assert!(targets[0].held_back && targets[0].off());
    assert_eq!(targets[0].owner, super::super::TargetOwner::Admin);
    drop(api);
    // The file keeps it as it was: with the secret back it works again.
    let api = api_with(
        RelayApi::new(INGRESS)
            .admin_secret(ADMIN.into())
            .state_file(&path),
        None,
        &clock,
    );
    let targets = api.registrations(true);
    assert!(!targets[0].off());
    let list = call(&api, Method::GET, "/relay/v1/targets", ADMIN, "").await;
    assert_eq!(targets_of(&list)[0]["paused"], false);
    let _ = key;
}

#[tokio::test]
async fn a_held_back_target_cannot_be_unpaused_while_not_allowed() {
    let path = temp_file("held-back-unpause");
    let clock = TestClock::new();
    let mut api = api_with(
        RelayApi::new(INGRESS)
            .admin_secret(ADMIN.into())
            .state_file(&path),
        None,
        &clock,
    );
    fake_targets(&mut api, Sent::Delivered);
    let key = issue_for_target(&api, 1).await;
    assert_eq!(
        call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY)
            .await
            .status,
        200
    );
    drop(api);
    // The ingress moved to the target's URL: the target is the relay's own now.
    let api = api_with(
        RelayApi::new("https://tickets.example/hook")
            .admin_secret(ADMIN.into())
            .state_file(&path),
        None,
        &clock,
    );
    let list = call(&api, Method::GET, "/relay/v1/targets", &key, "").await;
    let target = &targets_of(&list)[0];
    assert_eq!(target["paused"], true);
    let path = format!("/relay/v1/targets/{}", target["id"].as_str().unwrap());
    let answer = call(&api, Method::PATCH, &path, &key, r#"{"paused":false}"#).await;
    assert_eq!(
        (answer.status, code(&answer)),
        (422, "TARGET_ADDRESS_FORBIDDEN")
    );
}

#[tokio::test]
async fn changes_are_refused_once_the_relay_shuts_down() {
    let api = admin_api();
    api.stop_changes();
    let error = api
        .keys
        .issue(KeyRequest::new("late").into())
        .await
        .unwrap_err();
    assert!(matches!(error, KeyError::ShuttingDown));
    assert_eq!(error.code(), "SHUTTING_DOWN");
    let answer = super::Refusal::from(error);
    assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE);
}

/// A relay with the API, relaying every account, with deliveries answered by `sent`.
fn relay_with(api: Api) -> Relay {
    Relay::new(
        Vec::new(),
        None,
        Arc::new(crate::webhook::MemoryDeduper::new()),
    )
    .with_accounts(super::super::Accounts::Any)
    .with_api(Some(api))
}

fn statement(account: &str, id: &str, amount: i64) -> String {
    json!({
        "type": "StatementItem",
        "data": {"account": account, "statementItem": {
            "id": id, "time": 1_800_000_000, "description": "d", "mcc": 5411, "originalMcc": 5411,
            "amount": amount, "operationAmount": amount, "currencyCode": 980,
            "commissionRate": 0, "cashbackAmount": 0, "balance": 0, "hold": false
        }}
    })
    .to_string()
}

fn signed() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-sign", HeaderValue::from_static("c2lnbg=="));
    headers
}

#[tokio::test(start_paused = true)]
async fn registered_targets_get_what_their_filter_and_scope_let_through_until_they_fail_for_the_ttl()
 {
    let clock = TestClock::new();
    let mut api = api_with(
        RelayApi::new(INGRESS).admin_secret(ADMIN.into()),
        None,
        &clock,
    );
    let posts = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let seen = Arc::clone(&posts);
    let sender = Sender::Fake(Arc::new(
        move |_url: &Url, forward: &super::super::Forward| {
            seen.lock().unwrap().push(forward.body.clone());
            Box::pin(async {
                Sent::Refused(super::super::deliver::Failure::Status(
                    StatusCode::BAD_REQUEST,
                ))
            })
        },
    ));
    api.strict = sender.clone();
    api.privileged = sender;
    let key = issue_for_target(&api, 1).await;
    assert_eq!(
        call(
            &api,
            Method::POST,
            "/personal/webhook",
            &key,
            r#"{"webHookUrl":"https://tickets.example/hook","filter":{"direction":"credit"}}"#
        )
        .await
        .status,
        200
    );
    // Again with no filter: the filter stays.
    assert_eq!(
        call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY)
            .await
            .status,
        200
    );
    let relay = relay_with(api);
    let events = [
        statement("other", "1", 10), // out of the key's scope
        statement("jar", "2", -10),  // out of the filter
        statement("jar", "3", 1),    // delivered (and refused by the target)
        statement("jar", "4", 5),    // after the TTL, but only the second to fail
        statement("jar", "5", 5),    // the third: the failure removes the target
    ];
    for (n, body) in events.iter().enumerate() {
        if n == 3 {
            clock.advance(24 * 60 * 60 + 1);
        }
        if n == 4 {
            assert_eq!(relay.targets().len(), 1, "two events are not enough");
        }
        relay
            .relay(
                &signed(),
                body.as_bytes(),
                None,
                Duration::from_secs(30),
                Instant::now(),
            )
            .await
            .unwrap();
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let posted = posts.lock().unwrap().clone();
    assert_eq!(posted.len(), 3, "events 3, 4 and 5");
    assert_eq!(posted[0], events[2].as_bytes());
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(
        relay.targets().is_empty(),
        "removed after failing for the TTL"
    );
    relay.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test(start_paused = true)]
async fn a_retry_is_not_sent_once_the_target_or_its_key_changed() {
    for action in ["pause", "revoke", "narrow", "expire"] {
        let clock = TestClock::new();
        let mut api = api_with(
            RelayApi::new(INGRESS).admin_secret(ADMIN.into()),
            None,
            &clock,
        );
        let attempts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&attempts);
        let sender = Sender::Fake(Arc::new(
            move |_url: &Url, _forward: &super::super::Forward| {
                seen.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Sent::Retry(super::super::deliver::Failure::Timeout) })
            },
        ));
        api.strict = sender.clone();
        api.privileged = sender;
        let key = issue_for_target(&api, 1).await;
        let id = KeyId::parse(&key[4..14]).unwrap();
        assert_eq!(
            call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY)
                .await
                .status,
            200
        );
        let target = api.registrations(true)[0].target.id().clone();
        let keys = Arc::clone(&api.keys);
        let relay = relay_with(api);
        relay
            .relay(
                &signed(),
                statement("jar", "x", 1).as_bytes(),
                None,
                Duration::from_secs(30),
                Instant::now(),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(relay.targets()[0].queued, 1, "{action}: the retry waits");
        let path = format!("/relay/v1/targets/{target}");
        match action {
            "pause" => {
                let answer = relay
                    .serve(
                        Method::PATCH,
                        &path,
                        &token(&key),
                        br#"{"paused":true}"#,
                        None,
                    )
                    .await;
                assert_eq!(answer.status(), 200);
                assert_eq!(relay.targets()[0].queued, 0, "a pause drops what is queued");
                let answer = relay
                    .serve(
                        Method::PATCH,
                        &path,
                        &token(&key),
                        br#"{"paused":false}"#,
                        None,
                    )
                    .await;
                assert_eq!(answer.status(), 200);
            }
            "revoke" => keys.revoke(id).await.unwrap(),
            "narrow" => {
                keys.update(
                    id,
                    KeyUpdate::new()
                        .scope(Filter::default().direction(Direction::Debit))
                        .into(),
                )
                .await
                .unwrap();
            }
            _ => {
                keys.update(
                    id,
                    KeyUpdate::new()
                        .expires_at(Some(jiff::Timestamp::from_second(clock.get() + 1).unwrap()))
                        .into(),
                )
                .await
                .unwrap();
                clock.advance(2);
            }
        }
        tokio::time::sleep(Duration::from_secs(61)).await;
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert_eq!(attempts.load(Ordering::SeqCst), 1, "{action}");
        relay.shutdown(Duration::from_secs(1)).await;
    }
}

// ---------------------------------------------------------------- adopt_existing

/// A bank whose client-info says the webhook is `hook`, and whose webhook call answers
/// `set`.
async fn adoption_bank(hook: &str, set: u16) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/personal/client-info"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"clientId": "c1", "name": "N", "webHookUrl": hook})),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/personal/webhook"))
        .respond_with(ResponseTemplate::new(set))
        .mount(&server)
        .await;
    server
}

/// The old webhook is dropped only when the bank has not changed it for sure: exactly when
/// `Error::may_have_been_done` says no.
#[tokio::test]
async fn adopting_is_unknown_exactly_when_the_bank_may_have_the_webhook() {
    for (status, unknown) in [
        (202, true),
        (301, true),
        (303, true),
        (308, true),
        (400, false),
        (403, false),
        (408, true),
        // Sent once, so there was no attempt before it.
        (429, false),
        (500, true),
        (501, true),
    ] {
        let mut api = admin_api();
        fake_targets(&mut api, Sent::Delivered);
        let relay = relay_with(api);
        let bank = adoption_bank("https://tickets.example/hook", status).await;
        let client = bank_client(&bank, OWNER_TOKEN);
        let error = relay.adopt_existing(&client).await.unwrap_err();
        assert_eq!(error.is_unknown(), unknown, "{status}: {error:?}");
        let refused = matches!(&error, super::AdoptError::Refused { undo: None, .. });
        assert_eq!(refused, !unknown, "{status}: {error:?}");
        assert_eq!(relay.targets().len(), usize::from(unknown), "{status}");
        let posts = webhook_posts(&bank.received_requests().await.unwrap());
        assert_eq!(posts.len(), 1, "{status}");
    }
}

/// A client of a bank that is gone after it told its webhook: the call to set it finds no
/// connection.
async fn bank_that_goes_away() -> (Client, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let bank = tokio::spawn(async move {
        let (mut connection, _) = listener.accept().await.unwrap();
        drop(listener);
        let mut request = [0; 4096];
        assert!(connection.read(&mut request).await.unwrap() > 0);
        let body = r#"{"clientId":"c1","name":"N","webHookUrl":"https://tickets.example/hook"}"#;
        let answer = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n\
             content-length: {}\r\n\r\n{body}",
            body.len()
        );
        connection.write_all(answer.as_bytes()).await.unwrap();
        connection.shutdown().await.unwrap();
    });
    let client = Client::builder(OWNER_TOKEN)
        .base_url(url)
        .retry(monobank_core::RetryPolicy::none())
        .build()
        .unwrap();
    (client, bank)
}

#[tokio::test]
async fn adopting_without_a_connection_is_not_sent() {
    let mut api = admin_api();
    fake_targets(&mut api, Sent::Delivered);
    let relay = relay_with(api);
    let (client, bank) = bank_that_goes_away().await;
    let error = relay.adopt_existing(&client).await.unwrap_err();
    bank.await.unwrap();
    assert!(
        matches!(&error, super::AdoptError::NotSent { undo: None, .. }),
        "{error:?}"
    );
    assert!(relay.targets().is_empty(), "removed again");
}

/// The first call may have reached the bank, so its target holds the only copy of the old
/// URL: a second call that did nothing at the bank must not take it away.
#[tokio::test]
async fn a_second_adoption_that_fails_keeps_the_target_of_an_unknown_one() {
    for connected in [true, false] {
        let mut api = admin_api();
        fake_targets(&mut api, Sent::Delivered);
        let relay = relay_with(api);
        let bank = adoption_bank("https://tickets.example/hook", 500).await;
        let first = relay
            .adopt_existing(&bank_client(&bank, OWNER_TOKEN))
            .await
            .unwrap_err();
        assert!(first.is_unknown(), "{first:?}");
        let kept = format!("{:?}", relay.targets());
        assert_eq!(relay.targets().len(), 1);

        let second = if connected {
            let bank = adoption_bank("https://tickets.example/hook", 429).await;
            let client = bank_client(&bank, OWNER_TOKEN);
            relay.adopt_existing(&client).await.unwrap_err()
        } else {
            let (client, bank) = bank_that_goes_away().await;
            let error = relay.adopt_existing(&client).await.unwrap_err();
            bank.await.unwrap();
            error
        };
        let undone = match &second {
            super::AdoptError::Refused { undo, .. } => connected && undo.is_none(),
            super::AdoptError::NotSent { undo, .. } => !connected && undo.is_none(),
            _ => false,
        };
        assert!(undone, "{second:?}");
        assert_eq!(format!("{:?}", relay.targets()), kept, "{second:?}");
    }
}

fn webhook_posts(requests: &[wiremock::Request]) -> Vec<Value> {
    requests
        .iter()
        .filter(|r| r.method.as_str() == "POST")
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

#[tokio::test]
async fn adopt_existing_puts_the_relay_in_front_of_the_old_webhook() {
    let mut api = admin_api();
    let gets = fake_targets(&mut api, Sent::Delivered);
    let relay = relay_with(api);

    let bank = adoption_bank("https://tickets.example/bad", 200).await;
    let error = relay
        .adopt_existing(&bank_client(&bank, OWNER_TOKEN))
        .await
        .unwrap_err();
    assert!(
        matches!(
            &error,
            super::AdoptError::Target {
                code: "TARGET_CHECK_FAILED",
                ..
            }
        ),
        "{error:?}"
    );
    assert!(relay.targets().is_empty());
    assert!(
        webhook_posts(&bank.received_requests().await.unwrap()).is_empty(),
        "the bank is not changed"
    );

    let bank = adoption_bank("https://tickets.example/hook", 400).await;
    let error = relay
        .adopt_existing(&bank_client(&bank, OWNER_TOKEN))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, super::AdoptError::Refused { undo: None, .. }),
        "{error:?}"
    );
    assert!(!error.is_unknown());
    assert!(relay.targets().is_empty(), "removed again");

    let bank = adoption_bank("https://tickets.example/hook", 500).await;
    let error = relay
        .adopt_existing(&bank_client(&bank, OWNER_TOKEN))
        .await
        .unwrap_err();
    assert!(error.is_unknown(), "{error:?}");
    assert!(
        !error.to_string().contains("tickets"),
        "no URL in the error: {error}"
    );
    assert_eq!(relay.targets().len(), 1, "kept, so the old URL is not lost");

    let bank = adoption_bank("https://tickets.example/hook", 200).await;
    relay
        .adopt_existing(&bank_client(&bank, OWNER_TOKEN))
        .await
        .unwrap();
    assert_eq!(
        webhook_posts(&bank.received_requests().await.unwrap()),
        [json!({"webHookUrl": INGRESS})]
    );
    let targets = relay.targets();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].owner, super::super::TargetOwner::Adopted);
    assert_eq!(gets.load(Ordering::SeqCst), 4);

    let here = adoption_bank(INGRESS, 200).await;
    assert!(
        relay
            .bank_webhook_points_here(&bank_client(&here, OWNER_TOKEN))
            .await
            .unwrap()
    );
    relay
        .adopt_existing(&bank_client(&here, OWNER_TOKEN))
        .await
        .unwrap();
    assert!(
        webhook_posts(&here.received_requests().await.unwrap()).is_empty(),
        "nothing to do"
    );
    assert!(
        !relay
            .bank_webhook_points_here(&bank_client(&bank, OWNER_TOKEN))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn adopting_again_validates_and_restores_the_settings_and_a_refusal_puts_them_back() {
    let mut api = admin_api();
    let gets = fake_targets(&mut api, Sent::Delivered);
    let relay = relay_with(api);
    let bank = adoption_bank("https://tickets.example/hook", 200).await;
    relay
        .adopt_existing(&bank_client(&bank, OWNER_TOKEN))
        .await
        .unwrap();
    let id = relay.targets()[0].id.clone();
    let path = format!("/relay/v1/targets/{id}");
    let answer = relay
        .serve(
            Method::PATCH,
            &path,
            &token(ADMIN),
            br#"{"paused":true,"filter":{"direction":"debit"}}"#,
            None,
        )
        .await;
    assert_eq!(answer.status(), 200);

    let refusing = adoption_bank("https://tickets.example/hook", 403).await;
    let error = relay
        .adopt_existing(&bank_client(&refusing, OWNER_TOKEN))
        .await
        .unwrap_err();
    assert!(matches!(error, super::AdoptError::Refused { .. }));
    let kept = relay.api.as_ref().unwrap().registrations(true);
    assert!(kept[0].paused, "put back as it was");
    assert_eq!(
        kept[0].filter,
        Filter::default().direction(Direction::Debit)
    );

    relay
        .adopt_existing(&bank_client(&bank, OWNER_TOKEN))
        .await
        .unwrap();
    assert_eq!(gets.load(Ordering::SeqCst), 3, "each adoption validates");
    let kept = relay.api.as_ref().unwrap().registrations(true);
    assert_eq!(kept.len(), 1);
    assert!(!kept[0].paused, "every event again, as from the bank");
    assert_eq!(kept[0].filter, Filter::default());
}

#[tokio::test]
async fn adopt_existing_is_refused_without_the_api_and_after_shutdown() {
    let bank = adoption_bank("https://tickets.example/hook", 200).await;
    let relay = Relay::new(
        Vec::new(),
        None,
        Arc::new(crate::webhook::MemoryDeduper::new()),
    );
    let error = relay
        .adopt_existing(&bank_client(&bank, OWNER_TOKEN))
        .await
        .unwrap_err();
    assert!(matches!(error, super::AdoptError::NoApi));
    let relay = relay_with(admin_api());
    relay.shutdown(Duration::from_secs(1)).await;
    let error = relay
        .adopt_existing(&bank_client(&bank, OWNER_TOKEN))
        .await
        .unwrap_err();
    assert!(matches!(error, super::AdoptError::ShuttingDown));
    let error = relay.issue_key(KeyRequest::new("late")).await.unwrap_err();
    assert!(matches!(error, KeyError::ShuttingDown));
}

// ---------------------------------------------------------------- held-back targets
//
// As go-monobank-sdk's TestStoredTargetTheOptionsForbidIsHeldBack and the tests after
// it: a stored target the options no longer allow loads paused and stays in the file.

fn edit_state(path: &Path, edit: impl FnOnce(&mut Value)) {
    let mut state: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    edit(&mut state);
    std::fs::write(path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();
}

/// The URLs of the targets that get events, in order.
fn live_urls(api: &Api) -> Vec<String> {
    api.registrations(true)
        .iter()
        .filter(|registration| !registration.off())
        .map(|registration| registration.target.url().raw().to_owned())
        .collect()
}

fn stored_targets(path: &Path) -> Vec<Value> {
    let state: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    state["targets"].as_array().cloned().unwrap_or_default()
}

#[tokio::test]
async fn a_stored_target_each_option_forbids_is_held_back_and_kept() {
    let base = |path: &Path| {
        RelayApi::new(INGRESS)
            .admin_secret(ADMIN.into())
            .allow_private_targets(true)
            .state_file(path)
    };
    let first = temp_file("held-back-rules");
    let clock = TestClock::new();
    let mut api = api_with(base(&first), None, &clock);
    fake_targets(&mut api, Sent::Delivered);
    let key = issue_for_target(&api, 2).await;
    for url in ["https://one.example/s3cret", "https://two.example/s3cret"] {
        let body = format!(r#"{{"webHookUrl":"{url}"}}"#);
        assert_eq!(
            call(&api, Method::POST, "/personal/webhook", &key, &body)
                .await
                .status,
            200
        );
    }
    let body = r#"{"webHookUrl":"https://10.0.0.1/s3cret"}"#;
    assert_eq!(
        call(&api, Method::POST, "/personal/webhook", ADMIN, body)
            .await
            .status,
        200
    );
    let all: Vec<String> = live_urls(&api);
    let file = std::fs::read(&first).unwrap();
    drop(api);

    type Change = fn(RelayApi, &mut Value) -> RelayApi;
    let cases: [(&str, Change, usize, u16, &str); 5] = [
        (
            "address rules",
            |c, _| c.allow_private_targets(false),
            2,
            422,
            "TARGET_ADDRESS_FORBIDDEN",
        ),
        (
            "ingress",
            |_, _| {
                RelayApi::new("https://two.example/s3cret")
                    .admin_secret(ADMIN.into())
                    .allow_private_targets(true)
            },
            1,
            422,
            "TARGET_ADDRESS_FORBIDDEN",
        ),
        (
            "max_targets",
            |c, _| c.max_targets(2),
            2,
            409,
            "TOO_MANY_TARGETS",
        ),
        (
            "the key's slots",
            |c, state| {
                state["keys"][0]["maxTargets"] = json!(1);
                c
            },
            1,
            409,
            "KEY_FULL",
        ),
        (
            "plain http",
            |c, state| {
                state["targets"][1]["url"] = json!("http://two.example/s3cret");
                c
            },
            1,
            422,
            "TARGET_ADDRESS_FORBIDDEN",
        ),
    ];
    for (name, change, held, status, want) in cases {
        let path = temp_file(&format!(
            "held-back-{}",
            name.replace(' ', "-").replace('\'', "")
        ));
        std::fs::write(&path, &file).unwrap();
        let mut config = base(&path);
        edit_state(&path, |state| config = change(base(&path), state));
        let config = if name == "ingress" {
            config.state_file(&path)
        } else {
            config
        };
        let before = std::fs::read(&path).unwrap();
        let mut api = api_with(config, None, &clock);
        let gets = fake_targets(&mut api, Sent::Delivered);
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "{name}: the load writes nothing"
        );

        let list = call(&api, Method::GET, "/relay/v1/targets", ADMIN, "").await;
        let list = targets_of(&list);
        assert_eq!(list.len(), 3, "{name}");
        for (i, target) in list.iter().enumerate() {
            assert_eq!(target["paused"], i == held, "{name}: {}", all[i]);
        }
        assert_eq!(live_urls(&api).len(), 2, "{name}");
        assert!(!live_urls(&api).contains(&all[held]), "{name}");

        let id = list[held]["id"].as_str().unwrap().to_owned();
        let credential = if held == 2 {
            ADMIN.to_owned()
        } else {
            key.clone()
        };
        let target = format!("/relay/v1/targets/{id}");
        let answer = call(
            &api,
            Method::PATCH,
            &target,
            &credential,
            r#"{"paused":false}"#,
        )
        .await;
        assert_eq!((answer.status, code(&answer)), (status, want), "{name}");
        let answer = call(
            &api,
            Method::PATCH,
            &target,
            &credential,
            r#"{"filter":{"direction":"credit"}}"#,
        )
        .await;
        assert_eq!(answer.status, 200, "{name}");
        assert_eq!(
            live_urls(&api).len(),
            2,
            "{name}: another change does not resume it"
        );
        let saved = stored_targets(&path);
        assert_eq!(saved.len(), 3, "{name}");
        assert!(
            saved
                .iter()
                .all(|t| t.get("paused").is_none_or(|p| p == false)),
            "{name}: the file keeps what the owner set"
        );
        assert_eq!(gets.load(Ordering::SeqCst), 0, "{name}");
        assert_eq!(
            call(&api, Method::DELETE, &target, &credential, "")
                .await
                .status,
            204
        );
        assert_eq!(api.registrations(true).len(), 2, "{name}");
    }
}

/// A URL that an older version took, and this one cannot send to: only its target waits.
#[tokio::test]
async fn a_stored_target_with_a_url_of_no_use_does_not_stop_the_relay() {
    for (n, bad) in [
        "https:/s3cret.example/hook",
        "https:///s3cret.example/hook",
        "https://s3cret example/hook",
        "https://s3cret.example/%zz",
        "https://s3cret.example/ho\nok",
        "https://user:s3cret@t.example/hook",
        "https://xn--s3cret-.example/hook",
        "s3cret",
        "",
    ]
    .into_iter()
    .enumerate()
    {
        let path = temp_file(&format!("url-of-no-use-{n}"));
        let clock = TestClock::new();
        let config = || {
            RelayApi::new(INGRESS)
                .admin_secret(ADMIN.into())
                .state_file(&path)
        };
        let mut api = api_with(config(), None, &clock);
        fake_targets(&mut api, Sent::Delivered);
        for url in ["https://one.example/", "https://two.example/"] {
            let body = format!(r#"{{"url":"{url}"}}"#);
            let answer = call(&api, Method::POST, "/relay/v1/targets", ADMIN, &body).await;
            assert_eq!(answer.status, 200);
        }
        drop(api);
        edit_state(&path, |state| state["targets"][0]["url"] = json!(bad));

        let mut api = api_with(config(), None, &clock);
        let gets = fake_targets(&mut api, Sent::Delivered);
        let list = targets_of(&call(&api, Method::GET, "/relay/v1/targets", ADMIN, "").await);
        assert_eq!(list.len(), 2, "{bad:?}");
        assert_eq!(live_urls(&api), ["https://two.example/"], "{bad:?}");
        assert_eq!(
            [&list[0]["paused"], &list[1]["paused"]],
            [&json!(true), &json!(false)],
            "{bad:?}"
        );

        // It cannot be resumed or registered, and stays in the file until it is removed.
        let target = format!("/relay/v1/targets/{}", list[0]["id"].as_str().unwrap());
        let resume = r#"{"paused":false}"#;
        let answer = call(&api, Method::PATCH, &target, ADMIN, resume).await;
        assert!((400..500).contains(&answer.status), "{bad:?}");
        let body = json!({ "url": bad }).to_string();
        let answer = call(&api, Method::POST, "/relay/v1/targets", ADMIN, &body).await;
        assert!((400..500).contains(&answer.status), "{bad:?}");
        issue_for_target(&api, 1).await;
        let saved = stored_targets(&path);
        assert_eq!(saved.len(), 2, "{bad:?}");
        assert_eq!(saved[0]["url"], bad);
        assert_eq!(gets.load(Ordering::SeqCst), 0);
        let answer = call(&api, Method::DELETE, &target, ADMIN, "").await;
        assert_eq!(answer.status, 204, "{bad:?}");
        assert_eq!(stored_targets(&path).len(), 1, "{bad:?}");
    }
}

#[tokio::test]
async fn a_held_back_target_registered_again_is_refused_until_allowed() {
    for slots in [1, 2] {
        for paused in [false, true] {
            let name = format!("slots {slots}, paused {paused}");
            let path = temp_file(&format!("again-{slots}-{paused}"));
            let clock = TestClock::new();
            let config = |max: usize| {
                RelayApi::new(INGRESS)
                    .admin_secret(ADMIN.into())
                    .state_file(&path)
                    .max_targets(max)
            };
            let mut api = api_with(config(256), None, &clock);
            fake_targets(&mut api, Sent::Delivered);
            let body = r#"{"url":"https://one.example/"}"#;
            assert_eq!(
                call(&api, Method::POST, "/relay/v1/targets", ADMIN, body)
                    .await
                    .status,
                200
            );
            let key = issue_for_target(&api, slots).await;
            assert_eq!(
                call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY)
                    .await
                    .status,
                200
            );
            if paused {
                let id = api.registrations(true)[1].target.id().clone();
                let path = format!("/relay/v1/targets/{id}");
                assert_eq!(
                    call(&api, Method::PATCH, &path, &key, r#"{"paused":true}"#)
                        .await
                        .status,
                    200
                );
            }
            drop(api);
            let mut api = api_with(config(1), None, &clock);
            fake_targets(&mut api, Sent::Delivered);
            let answer = call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY).await;
            assert_eq!(
                (answer.status, code(&answer)),
                (409, "TOO_MANY_TARGETS"),
                "{name}"
            );
            let new_url = r#"{"webHookUrl":"https://new.example/"}"#;
            let answer = call(&api, Method::POST, "/personal/webhook", &key, new_url).await;
            assert_eq!(
                (answer.status, code(&answer)),
                (409, "TOO_MANY_TARGETS"),
                "{name}: another URL in a held-back slot is under the same limit"
            );
            assert_eq!(live_urls(&api), ["https://one.example/"], "{name}");

            let first = api.registrations(true)[0].target.id().clone();
            let first = format!("/relay/v1/targets/{first}");
            assert_eq!(
                call(&api, Method::DELETE, &first, ADMIN, "").await.status,
                204
            );
            assert_eq!(
                call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY)
                    .await
                    .status,
                200,
                "{name}"
            );
            let want: &[&str] = if paused {
                &[]
            } else {
                &["https://tickets.example/hook"]
            };
            assert_eq!(
                live_urls(&api),
                want,
                "{name}: what its owner paused stays paused"
            );
            assert_eq!(stored_targets(&path).len(), 1, "{name}");
        }
    }
}

#[tokio::test]
async fn a_one_slot_key_with_more_targets_in_the_file_replaces_its_live_one_and_never_doubles() {
    let path = temp_file("file-holds-more");
    let clock = TestClock::new();
    let config = || {
        RelayApi::new(INGRESS)
            .admin_secret(ADMIN.into())
            .state_file(&path)
    };
    let mut api = api_with(config(), None, &clock);
    fake_targets(&mut api, Sent::Delivered);
    let key = issue_for_target(&api, 2).await;
    for url in ["https://one.example/", "https://two.example/"] {
        let body = format!(r#"{{"webHookUrl":"{url}"}}"#);
        assert_eq!(
            call(&api, Method::POST, "/personal/webhook", &key, &body)
                .await
                .status,
            200
        );
    }
    drop(api);
    edit_state(&path, |state| state["keys"][0]["maxTargets"] = json!(1));
    let file = std::fs::read(&path).unwrap();

    // Go #272: the held-back target sent again is KEY_FULL, not stored twice.
    let mut api = api_with(config(), None, &clock);
    fake_targets(&mut api, Sent::Delivered);
    assert_eq!(
        live_urls(&api),
        ["https://one.example/"],
        "the second is held back"
    );
    let two = r#"{"webHookUrl":"https://two.example/"}"#;
    let answer = call(&api, Method::POST, "/personal/webhook", &key, two).await;
    assert_eq!((answer.status, code(&answer)), (409, "KEY_FULL"));
    let urls: Vec<Value> = stored_targets(&path)
        .iter()
        .map(|t| t["url"].clone())
        .collect();
    assert_eq!(
        urls,
        [json!("https://one.example/"), json!("https://two.example/")]
    );
    drop(api);
    assert_eq!(
        api_with(config(), None, &clock).registrations(true).len(),
        2,
        "the file loads again"
    );

    // A new URL takes the place of the live target.
    std::fs::write(&path, &file).unwrap();
    let mut api = api_with(config(), None, &clock);
    fake_targets(&mut api, Sent::Delivered);
    let new = r#"{"webHookUrl":"https://new.example/"}"#;
    assert_eq!(
        call(&api, Method::POST, "/personal/webhook", &key, new)
            .await
            .status,
        200
    );
    assert_eq!(live_urls(&api), ["https://new.example/"]);
    let urls: Vec<Value> = stored_targets(&path)
        .iter()
        .map(|t| t["url"].clone())
        .collect();
    assert_eq!(
        urls,
        [json!("https://new.example/"), json!("https://two.example/")]
    );
}

#[tokio::test]
async fn targets_of_a_credential_the_options_dropped_are_held_back_and_a_new_secret_value_is_not_that()
 {
    let path = temp_file("missing-credential");
    let clock = TestClock::new();
    let mut api = api_with(
        RelayApi::new(INGRESS)
            .admin_secret(ADMIN.into())
            .state_file(&path),
        None,
        &clock,
    );
    fake_targets(&mut api, Sent::Delivered);
    assert_eq!(
        call(&api, Method::POST, "/personal/webhook", ADMIN, HOOK_BODY)
            .await
            .status,
        200
    );
    drop(api);
    let other_secret = "another-admin-secret-of-32-characters-at-least";
    let api = api_with(
        RelayApi::new(INGRESS)
            .admin_secret(other_secret.into())
            .state_file(&path),
        None,
        &clock,
    );
    assert_eq!(
        live_urls(&api),
        ["https://tickets.example/hook"],
        "a new value of the secret pauses nothing"
    );
    drop(api);
    let api = api_with(RelayApi::new(INGRESS).state_file(&path), None, &clock);
    assert!(live_urls(&api).is_empty(), "no admin secret: held back");
    drop(api);
    edit_state(&path, |state| {
        state["targets"][0]["owner"] = json!("account");
    });
    let api = api_with(RelayApi::new(INGRESS).state_file(&path), None, &clock);
    assert_eq!(api.registrations(true).len(), 1);
    assert!(live_urls(&api).is_empty(), "no account check: held back");
}

#[tokio::test]
async fn adopting_with_an_ingress_the_client_does_not_send_to_undoes_the_target() {
    let mut api = api(RelayApi::new("http://relay.example/hook").admin_secret(ADMIN.into()));
    fake_targets(&mut api, Sent::Delivered);
    let relay = relay_with(api);
    let bank = adoption_bank("https://tickets.example/hook", 200).await;
    let error = relay
        .adopt_existing(&bank_client(&bank, OWNER_TOKEN))
        .await
        .unwrap_err();
    assert!(
        matches!(error, super::AdoptError::NotSent { undo: None, .. }),
        "{error:?}"
    );
    assert!(
        !error.is_unknown(),
        "nothing was sent: no reason to call again"
    );
    assert!(relay.targets().is_empty());
}

#[test]
fn target_types_show_no_path_in_debug() {
    let api = api(RelayApi::new("https://relay.example/s3cret-ingress").admin_secret(ADMIN.into()));
    let rules = format!("{:?}", api.keys.rules);
    assert!(rules.contains("https://relay.example/***"), "{rules}");
    assert!(!rules.contains("s3cret"), "{rules}");
    let fields = super::body::read_target_fields(
        br#"{"url":"https://t.example/s3cret?q=1"}"#,
        &["url", "filter", "paused"],
    )
    .unwrap();
    let fields = format!("{fields:?}");
    assert!(fields.contains("https://t.example/***"), "{fields}");
    assert!(!fields.contains("s3cret"), "{fields}");
}

#[tokio::test]
async fn a_host_the_client_cannot_use_fails_the_check() {
    assert!(
        Url::parse("https://xn--a.example/hook", false).is_err(),
        "the url crate refuses it"
    );
    let mut api = admin_api();
    let gets = fake_targets(&mut api, Sent::Delivered);
    let body = r#"{"url":"https://xn--a.example/hook"}"#;
    let answer = call(&api, Method::POST, "/relay/v1/targets", ADMIN, body).await;
    assert_eq!((answer.status, code(&answer)), (422, "TARGET_CHECK_FAILED"));
    assert_eq!(gets.load(Ordering::SeqCst), 0);
}

// ---------------------------------------------------------------- pulling events
//
// The wire of plans/webhook-relay.md ("Pulling events"), agreed with go-monobank-sdk on
// 2026-12-24.

const NEXT: &str = "/relay/v1/events/next";

struct Pulled {
    status: u16,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Pulled {
    fn cursor(&self) -> String {
        self.headers["x-mono-relay-cursor"]
            .to_str()
            .unwrap()
            .to_owned()
    }

    fn code(&self) -> String {
        serde_json::from_slice::<Value>(&self.body).unwrap()["errCode"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

async fn pull(relay: &Relay, credential: &str, query: &str) -> Pulled {
    let path = if query.is_empty() {
        NEXT.to_owned()
    } else {
        format!("{NEXT}?{query}")
    };
    let response = relay
        .serve(Method::GET, &path, &token(credential), b"", None)
        .await;
    assert_eq!(response.headers()["x-mono-relay"], "1");
    assert_eq!(response.headers()["cache-control"], "no-store");
    Pulled {
        status: response.status().as_u16(),
        headers: response.headers().clone(),
        body: response.body().to_vec(),
    }
}

async fn bank_sends(relay: &Relay, account: &str, id: &str) -> String {
    let body = statement(account, id, 100);
    let mut headers = signed();
    headers.insert("x-key-id", HeaderValue::from_static("bank-key-id"));
    relay
        .relay(
            &headers,
            body.as_bytes(),
            None,
            Duration::from_secs(30),
            Instant::now(),
        )
        .await
        .unwrap();
    body
}

/// A device that pulls gets an event that was held back for its hops when it comes again
/// with fewer, once.
#[tokio::test]
async fn a_pull_gets_an_event_that_comes_again_with_fewer_hops() {
    let api = admin_api();
    let key = issue_for_target(&api, 1).await;
    let relay = relay_with(api);
    let start = pull(&relay, &key, "").await;
    assert_eq!(start.status, 204);
    let body = statement("jar", "tx1", 100);
    let event = crate::webhook::parse(body.as_bytes()).unwrap();
    let lease = Duration::from_secs(30);
    let mut far = signed();
    far.insert("x-mono-relay-hops", HeaderValue::from_static("4"));
    relay
        .relay(&far, body.as_bytes(), Some(&event), lease, Instant::now())
        .await
        .unwrap();
    // What the receiver does with a duplicate: still too many hops, then few, twice.
    for headers in [&far, &signed(), &signed()] {
        relay
            .relay_skipped(
                headers,
                body.as_bytes(),
                &event,
                lease,
                Instant::now(),
                &monobank_core::webhook::StoreTime::new(Instant::now()),
            )
            .await
            .unwrap();
    }
    let got = pull(&relay, &key, "").await;
    assert_eq!((got.status, got.body), (200, body.into_bytes()));
    let after = format!(
        "after={}",
        got.headers["x-mono-relay-cursor"].to_str().unwrap()
    );
    assert_eq!(pull(&relay, &key, &after).await.status, 204, "once");
}

#[tokio::test]
async fn info_names_the_pull_feature() {
    let api = admin_api();
    let answer = call(&api, Method::GET, "/relay/v1/info", "", "").await;
    assert_eq!(
        answer.body,
        json!({"protocol": "relay/1", "features": ["pull"]})
    );
}

#[tokio::test]
async fn only_a_relay_key_pulls_with_a_valid_query() {
    let api = admin_api();
    let key = issue_for_target(&api, 1).await;
    let relay = relay_with(api);
    let answer = pull(&relay, ADMIN, "").await;
    assert_eq!((answer.status, answer.code()), (403, "FORBIDDEN".into()));
    assert_eq!(pull(&relay, "", "").await.status, 401);
    let post = relay
        .serve(Method::POST, NEXT, &token(&key), b"", None)
        .await;
    assert_eq!(post.status(), 405);
    assert_eq!(post.headers()["allow"], "GET");
    for query in [
        "after=x",
        "after=aaaaaaaaaaaaaaaa.01",
        "after=aaaaaaaaaaaaaaaa.1&after=aaaaaaaaaaaaaaaa.1",
        "wait=26",
        "wait=-1",
        "wait=+1",
        "wait=1.5",
        "wait=",
        "wait=0&wait=0",
        "after=aaaaaaaaaaaaaaaa.%",
    ] {
        let answer = pull(&relay, &key, query).await;
        assert_eq!(
            (answer.status, answer.code()),
            (400, "BAD_REQUEST".into()),
            "{query}"
        );
    }
    let answer = pull(&relay, &key, "other=1&wait=0").await;
    assert_eq!(answer.status, 204, "other parameters are ignored");
}

#[tokio::test]
async fn events_come_one_at_a_time_byte_exact_until_the_cursor_moves_on() {
    let api = admin_api();
    let key = issue_for_target(&api, 1).await;
    let relay = relay_with(api);
    let first = pull(&relay, &key, "").await;
    assert_eq!(first.status, 204);
    assert!(first.body.is_empty());
    let start = first.cursor();
    let (epoch, seq) = start.split_once('.').unwrap();
    assert_eq!((epoch.len(), seq), (16, "0"));
    let one = bank_sends(&relay, "jar", "1").await;
    bank_sends(&relay, "other", "out-of-scope").await;
    let two = bank_sends(&relay, "jar", "2").await;
    let answer = pull(&relay, &key, &format!("after={start}")).await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, one.as_bytes(), "the bank's bytes");
    assert_eq!(answer.headers["x-sign"], "c2lnbg==");
    assert_eq!(answer.headers["x-key-id"], "bank-key-id");
    assert_eq!(answer.headers["content-type"], "application/json");
    assert!(answer.headers.get("x-mono-relay-hops").is_none());
    assert_eq!(answer.cursor(), format!("{epoch}.1"));
    // At least once: not acknowledged yet.
    assert_eq!(
        pull(&relay, &key, &format!("after={start}")).await.body,
        one.as_bytes()
    );
    let answer = pull(&relay, &key, &format!("after={epoch}.1")).await;
    assert_eq!(
        (answer.body.as_slice(), answer.cursor()),
        (two.as_bytes(), format!("{epoch}.2"))
    );
    let done = pull(&relay, &key, &format!("after={epoch}.2")).await;
    assert_eq!((done.status, done.cursor()), (204, format!("{epoch}.2")));
    let ahead = pull(&relay, &key, &format!("after={epoch}.3")).await;
    assert_eq!((ahead.status, ahead.code()), (400, "BAD_REQUEST".into()));
    assert_eq!(
        serde_json::from_slice::<Value>(&ahead.body).unwrap()["errText"],
        "the cursor is ahead of the relay"
    );
}

#[tokio::test(start_paused = true)]
async fn a_long_poll_answers_the_next_event_or_204_when_the_wait_ends() {
    let api = admin_api();
    let key = issue_for_target(&api, 1).await;
    let relay = Arc::new(relay_with(api));
    let start = pull(&relay, &key, "").await.cursor();
    let waiting = {
        let (relay, key, start) = (Arc::clone(&relay), key.clone(), start.clone());
        tokio::spawn(async move { pull(&relay, &key, &format!("after={start}&wait=25")).await })
    };
    tokio::time::sleep(Duration::from_secs(3)).await;
    let busy = pull(&relay, &key, "").await;
    assert_eq!((busy.status, busy.code()), (409, "PULL_IN_PROGRESS".into()));
    assert_eq!(busy.headers["retry-after"], "1");
    let one = bank_sends(&relay, "jar", "1").await;
    let answer = waiting.await.unwrap();
    assert_eq!(
        (answer.status, answer.body.as_slice()),
        (200, one.as_bytes())
    );

    let cursor = answer.cursor();
    let started = Instant::now();
    let answer = pull(&relay, &key, &format!("after={cursor}&wait=25")).await;
    assert_eq!(answer.status, 204);
    assert_eq!(answer.cursor(), cursor);
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(25),
        "exactly the wait"
    );
}

#[tokio::test(start_paused = true)]
async fn a_waiting_pull_ends_with_403_on_revocation_and_503_on_shutdown() {
    let api = admin_api();
    let key = issue_for_target(&api, 1).await;
    let id = KeyId::parse(&key[4..14]).unwrap();
    let keys = Arc::clone(&api.keys);
    let relay = Arc::new(relay_with(api));
    // Each pull is timed in its own task. On the paused clock a pull that missed its
    // wake-up would still end, at 25 s, so each must end at 1 s.
    let spawn_pull = |key: &str| {
        let (relay, key) = (Arc::clone(&relay), key.to_owned());
        tokio::spawn(async move {
            let started = Instant::now();
            let answer = pull(&relay, &key, "wait=25").await;
            (answer, started.elapsed())
        })
    };
    let waiting = spawn_pull(&key);
    tokio::time::sleep(Duration::from_secs(1)).await;
    keys.revoke(id).await.unwrap();
    let (answer, waited) = waiting.await.unwrap();
    assert_eq!((answer.status, answer.code()), (403, "FORBIDDEN".into()));
    assert_eq!(waited, Duration::from_secs(1), "woken by the revocation");

    let other = relay
        .issue_key(KeyRequest::new("device"))
        .await
        .unwrap()
        .key
        .expose_secret()
        .to_owned();
    let waiting = spawn_pull(&other);
    tokio::time::sleep(Duration::from_secs(1)).await;
    relay.shutdown(Duration::from_secs(1)).await;
    let (answer, waited) = waiting.await.unwrap();
    assert_eq!(
        (answer.status, answer.code()),
        (503, "SHUTTING_DOWN".into())
    );
    assert_eq!(waited, Duration::from_secs(1), "woken by the shutdown");
}

// ------------------------------------------------- a removal whose save fails (#352)
//
// While a revocation or a target removal is being saved, the key or target keeps
// queueing, but nothing is delivered and no pull is answered. If the save commits, the
// queue is dropped; if it fails, the queue is delivered as if nothing had happened.

/// A relay with a state file written by `writer` (free for the setup), a key whose scope
/// is the account `jar` with a target and a mailbox, and the bodies its target got.
struct Held {
    relay: Arc<Relay>,
    keys: Arc<super::keys::KeyStore>,
    writer: Arc<SlowWriter>,
    /// Keeps its directory while the test runs.
    _path: TempFile,
    key: String,
    id: KeyId,
    target: String,
    start: String,
    posts: Arc<Mutex<Vec<Vec<u8>>>>,
    /// The URLs the posts went to.
    urls: Arc<Mutex<Vec<String>>>,
    clock: TestClock,
}

async fn held() -> Held {
    held_with(Arc::new(crate::webhook::MemoryDeduper::new())).await
}

async fn held_with(record: Arc<dyn monobank_core::webhook::Deduper>) -> Held {
    let path = temp_file("held");
    let writer = SlowWriter::new();
    writer.free.store(true, Ordering::SeqCst);
    let clock = TestClock::new();
    let config = RelayApi::new(INGRESS)
        .admin_secret(ADMIN.into())
        .state_file(&path);
    let mut api = with_writer(api_with(config, None, &clock), writer.writer());
    let posts = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let urls = Arc::new(Mutex::new(Vec::<String>::new()));
    let (seen, went_to) = (Arc::clone(&posts), Arc::clone(&urls));
    let sender = Sender::FakeGet(
        Arc::new(move |url: &Url, forward: &super::super::Forward| {
            went_to.lock().unwrap().push(url.raw().to_owned());
            seen.lock().unwrap().push(forward.body.clone());
            Box::pin(async { Sent::Delivered })
        }),
        Arc::new(|_url: &Url| Box::pin(async { Ok(()) })),
    );
    api.strict = sender.clone();
    api.privileged = sender;
    let key = issue_for_target(&api, 1).await;
    let id = KeyId::parse(&key[4..14]).unwrap();
    let posted = call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY).await;
    assert_eq!(posted.status, 200);
    let list = call(&api, Method::GET, "/relay/v1/targets", &key, "").await;
    let target = targets_of(&list)[0]["id"].as_str().unwrap().to_owned();
    let keys = Arc::clone(&api.keys);
    let mut relay = relay_with(api);
    relay.record = record;
    let relay = Arc::new(relay);
    let start = pull(&relay, &key, "").await.cursor();
    Held {
        relay,
        keys,
        writer,
        _path: path,
        key,
        id,
        target,
        start,
        posts,
        urls,
        clock,
    }
}

impl Drop for Held {
    /// Lets a write the test still holds go, so a failed assertion ends the test instead
    /// of leaving the runtime waiting for the blocked write.
    fn drop(&mut self) {
        self.writer.free.store(true, Ordering::SeqCst);
        self.writer.open_once();
    }
}

impl Held {
    /// The next write waits for the test, and fails when `fail` is set.
    fn hold_the_next_write(&self, fail: bool) {
        self.writer.fail.store(fail, Ordering::SeqCst);
        self.writer.free.store(false, Ordering::SeqCst);
    }

    fn posted(&self) -> Vec<Vec<u8>> {
        self.posts.lock().unwrap().clone()
    }

    /// Waits until the target got `n` events, or a second has passed.
    async fn wait_for_posts(&self, n: usize) -> Vec<Vec<u8>> {
        for _ in 0..100 {
            if self.posted().len() >= n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.posted()
    }

    /// The key's target as the relay holds it.
    fn target(&self) -> Arc<super::super::Target> {
        Arc::clone(&self.keys.registrations(false)[0].target)
    }

    /// Waits until a held write has started.
    async fn write_started(&self) {
        self.writer.entered.notified().await;
    }

    /// Lets the held write go, failing or not.
    fn finish_write(&self, fail: bool) {
        self.writer.fail.store(fail, Ordering::SeqCst);
        self.writer.open_once();
    }

    fn spawn_revoke(&self) -> tokio::task::JoinHandle<Result<(), KeyError>> {
        let (keys, id) = (Arc::clone(&self.keys), self.id.clone());
        tokio::spawn(async move { keys.revoke(id).await })
    }

    /// The key's own call through the relay, in a task: the status it answers.
    fn spawn_call(&self, method: Method, path: &str, body: &str) -> tokio::task::JoinHandle<u16> {
        let relay = Arc::clone(&self.relay);
        let (path, key, body) = (path.to_owned(), self.key.clone(), body.to_owned());
        tokio::spawn(async move {
            relay
                .serve(method, &path, &token(&key), body.as_bytes(), None)
                .await
                .status()
                .as_u16()
        })
    }

    /// Waits until the key is refused (its revocation has begun).
    async fn until_refused(&self) {
        for _ in 0..100 {
            let answer = self
                .relay
                .serve(
                    Method::GET,
                    "/relay/v1/whoami",
                    &token(&self.key),
                    b"",
                    None,
                )
                .await;
            if answer.status() == 403 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the key is still accepted");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_during_a_revocation_whose_save_fails_are_delivered_after_it() {
    let held = held().await;
    held.hold_the_next_write(true);
    let revoke = tokio::spawn({
        let (keys, id) = (Arc::clone(&held.keys), held.id.clone());
        async move { keys.revoke(id).await }
    });
    held.writer.entered.notified().await;
    let one = bank_sends(&held.relay, "jar", "1").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        held.posted().is_empty(),
        "nothing is delivered while it is saved"
    );
    let refused = pull(&held.relay, &held.key, &format!("after={}", held.start)).await;
    assert_eq!(refused.status, 403, "the key is refused while it is saved");
    held.writer.open_once();
    assert!(matches!(revoke.await.unwrap(), Err(KeyError::State(_))));
    // The save failed: the key is back, and what came meanwhile is delivered.
    assert_eq!(held.wait_for_posts(1).await, vec![one.clone().into_bytes()]);
    let pulled = pull(&held.relay, &held.key, &format!("after={}", held.start)).await;
    assert_eq!(
        (pulled.status, pulled.body.as_slice()),
        (200, one.as_bytes())
    );
    let (epoch, _) = held.start.split_once('.').unwrap();
    assert_eq!(
        pulled.cursor(),
        format!("{epoch}.1"),
        "no gap: the next number"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_during_a_revocation_that_is_saved_are_dropped() {
    let held = held().await;
    let target = held.target();
    held.hold_the_next_write(false);
    let revoke = tokio::spawn({
        let (keys, id) = (Arc::clone(&held.keys), held.id.clone());
        async move { keys.revoke(id).await }
    });
    held.writer.entered.notified().await;
    bank_sends(&held.relay, "jar", "1").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    held.writer.open_once();
    revoke.await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(held.posted().is_empty());
    let refused = pull(&held.relay, &held.key, "").await;
    assert_eq!(refused.status, 403);
    let statuses = held.relay.targets();
    assert!(statuses.is_empty(), "the key's target went with it");
    // Queued, then dropped and counted: not "never queued".
    let (queued, _, delivered, dropped) = target.counters();
    assert_eq!((queued, delivered, dropped), (0, 0, 1));
    assert!(
        held.keys.mailboxes().keys().is_empty(),
        "the mailbox went too"
    );
}

/// The key replaces its target while the write of that change hangs; its revocation
/// begins meanwhile, and the replacement commits before the revocation is written. The
/// new target must be held with the key's others (#363 review).
async fn a_target_added_while_its_key_waits_to_be_revoked(fail: bool) -> Held {
    let held = held().await;
    held.hold_the_next_write(false);
    let replace = held.spawn_call(
        Method::POST,
        "/personal/webhook",
        r#"{"webHookUrl":"https://tickets.example/new"}"#,
    );
    held.write_started().await;
    let revoke = held.spawn_revoke();
    held.until_refused().await;
    held.finish_write(false);
    assert_eq!(replace.await.unwrap(), 200, "the replacement commits");
    held.write_started().await;
    let one = bank_sends(&held.relay, "jar", "1").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        held.posted().is_empty(),
        "nothing is delivered while it is saved"
    );
    held.finish_write(fail);
    let revoked = revoke.await.unwrap();
    if fail {
        assert!(matches!(revoked, Err(KeyError::State(_))));
        assert_eq!(held.wait_for_posts(1).await, vec![one.into_bytes()]);
    } else {
        revoked.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(held.posted().is_empty());
        assert!(held.relay.targets().is_empty());
    }
    held
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_target_added_while_its_key_waits_for_a_failed_revocation_is_held_then_released() {
    a_target_added_while_its_key_waits_to_be_revoked(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_target_added_while_its_key_waits_for_a_saved_revocation_is_held_then_dropped() {
    a_target_added_while_its_key_waits_to_be_revoked(false).await;
}

// One thread, so what a task did in one poll is done when another task looks: a change
// counted as waiting is in the lock's queue.
#[tokio::test]
async fn a_revocation_saved_by_another_changes_write_drops_what_came_meanwhile() {
    tokio::time::timeout(
        Duration::from_secs(20),
        a_revocation_saved_by_another_changes_write(),
    )
    .await
    .expect("the changes ran in another order");
}

async fn a_revocation_saved_by_another_changes_write() {
    let held = held().await;
    let target = held.target();
    held.hold_the_next_write(false);
    // Another change holds the lock with its write; a second one waits for it, then
    // the revocation begins: the second change's write saves the revocation too.
    let first = {
        let keys = Arc::clone(&held.keys);
        tokio::spawn(async move { keys.issue(KeyRequest::new("a").into()).await })
    };
    held.write_started().await;
    let second = {
        let keys = Arc::clone(&held.keys);
        tokio::spawn(async move { keys.issue(KeyRequest::new("b").into()).await })
    };
    // The first holds the lock and the second waits for it, ahead of the revocation.
    while held.keys.changes() < 2 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let revoke = held.spawn_revoke();
    held.until_refused().await;
    held.finish_write(false);
    first.await.unwrap().unwrap();
    held.write_started().await;
    bank_sends(&held.relay, "jar", "1").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        held.posted().is_empty(),
        "nothing is delivered while it is saved"
    );
    held.finish_write(false);
    second.await.unwrap().unwrap();
    revoke.await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(held.posted().is_empty());
    assert_eq!(target.counters().3, 1, "queued, then dropped and counted");
    assert!(held.relay.targets().is_empty());
}

/// While the removal of the key's target by `remove` (a call of the key) is written and
/// the write fails: nothing is sent meanwhile, and what came is delivered after.
async fn a_removal_whose_save_fails(method: Method, path: &str, body: &str) {
    let held = held().await;
    held.hold_the_next_write(true);
    let path = path.replace("{target}", &held.target);
    let remove = held.spawn_call(method, &path, body);
    held.write_started().await;
    let one = bank_sends(&held.relay, "jar", "1").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        held.posted().is_empty(),
        "nothing is delivered while it is saved"
    );
    held.finish_write(true);
    assert_eq!(remove.await.unwrap(), 500);
    assert_eq!(held.wait_for_posts(1).await, vec![one.into_bytes()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_during_an_emptied_webhook_whose_save_fails_are_delivered_after_it() {
    a_removal_whose_save_fails(Method::POST, "/personal/webhook", r#"{"webHookUrl":""}"#).await;
}

/// A slot's URL is replaced: the old target is not held, so it gets what comes until the
/// change is saved, and after a failed save it goes on (#363 review).
async fn a_replaced_slot(fail: bool) {
    const NEW: &str = "https://tickets.example/new";
    let held = held().await;
    let old = held.target().url().raw().to_owned();
    assert_ne!(old, NEW);
    held.hold_the_next_write(fail);
    let body = format!(r#"{{"webHookUrl":"{NEW}"}}"#);
    let replace = held.spawn_call(Method::POST, "/personal/webhook", &body);
    held.write_started().await;
    let one = bank_sends(&held.relay, "jar", "1").await.into_bytes();
    assert_eq!(
        held.wait_for_posts(1).await,
        std::slice::from_ref(&one),
        "delivered while it is saved"
    );
    held.finish_write(fail);
    assert_eq!(replace.await.unwrap(), if fail { 500 } else { 200 });
    let two = bank_sends(&held.relay, "jar", "2").await.into_bytes();
    assert_eq!(held.wait_for_posts(2).await, [one, two], "each once");
    let second = if fail { old.as_str() } else { NEW };
    assert_eq!(*held.urls.lock().unwrap(), [old.as_str(), second]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_while_a_slot_is_replaced_go_to_the_old_url_until_it_is_saved() {
    a_replaced_slot(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_go_on_to_the_old_url_when_replacing_the_slot_is_not_saved() {
    a_replaced_slot(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_during_a_removal_for_failing_whose_save_fails_are_delivered_after_it() {
    let held = held().await;
    let target = held.target();
    // Failing since 1970: past any failure TTL.
    target.set_health(None, Some(0));
    for event in [b"a", b"b", b"c"] {
        target.lock().give_up(event);
    }
    held.hold_the_next_write(true);
    let remove = tokio::spawn(Arc::clone(&held.keys).remove_failing(Arc::clone(&target)));
    held.write_started().await;
    let one = bank_sends(&held.relay, "jar", "1").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        held.posted().is_empty(),
        "nothing is delivered while it is saved"
    );
    held.finish_write(true);
    remove.await.unwrap();
    assert_eq!(held.wait_for_posts(1).await, vec![one.into_bytes()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_target_keeps_its_queue_bound() {
    let held = held().await;
    let target = held.target();
    held.hold_the_next_write(true);
    let revoke = held.spawn_revoke();
    held.write_started().await;
    for n in 0..=super::super::MAX_QUEUED {
        bank_sends(&held.relay, "jar", &format!("e{n}")).await;
    }
    let (queued, in_flight, delivered, dropped) = target.counters();
    assert_eq!(
        (queued, in_flight, delivered),
        (super::super::MAX_QUEUED, 0, 0)
    );
    assert_eq!(dropped, 1, "the oldest, past the bound");
    held.finish_write(true);
    assert!(revoke.await.unwrap().is_err());
    // Released: the 1024 it kept are sent.
    for _ in 0..500 {
        if held.posted().len() >= super::super::MAX_QUEUED {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(held.posted().len(), super::super::MAX_QUEUED);
    // The mailbox kept its bound too: the oldest is gone, and the cursor shows it.
    let pulled = pull(&held.relay, &held.key, &format!("after={}", held.start)).await;
    let (epoch, _) = held.start.split_once('.').unwrap();
    assert_eq!(pulled.status, 200);
    assert_eq!(pulled.cursor(), format!("{epoch}.2"), "event 1 was dropped");
}

/// A pull that waits `wait` seconds when the revocation of its key begins; the write is
/// held, and an event came meanwhile (the bodies: the event's). For a test on one thread:
/// a pull takes its place and looks at the mailbox in one poll, so one that has the place
/// has looked.
async fn a_pull_waiting_during_a_revocation(
    wait: u8,
) -> (
    Held,
    tokio::task::JoinHandle<Pulled>,
    tokio::task::JoinHandle<Result<(), KeyError>>,
    String,
) {
    let held = held().await;
    held.hold_the_next_write(false);
    let waiting = tokio::spawn({
        let (relay, key) = (Arc::clone(&held.relay), held.key.clone());
        let query = format!("after={}&wait={wait}", held.start);
        async move { pull(&relay, &key, &query).await }
    });
    while !held.keys.mailboxes().is_pulling(&held.id) {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let revoke = held.spawn_revoke();
    held.write_started().await;
    let one = bank_sends(&held.relay, "jar", "1").await;
    // A pull that comes now is refused, not kept waiting.
    let new = pull(&held.relay, &held.key, "wait=25").await;
    assert_eq!(new.status, 403);
    (held, waiting, revoke, one)
}

#[tokio::test]
async fn a_waiting_pull_is_refused_once_the_revocation_is_saved() {
    let (held, waiting, revoke, _) = a_pull_waiting_during_a_revocation(25).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished(), "it waits while the save lasts");
    held.finish_write(false);
    revoke.await.unwrap().unwrap();
    let answer = tokio::time::timeout(Duration::from_secs(5), waiting).await;
    let answer = answer.expect("woken by the commit").unwrap();
    assert_eq!(answer.status, 403);
}

#[tokio::test]
async fn a_waiting_pull_gets_the_event_that_came_during_a_revocation_not_saved() {
    let (held, waiting, revoke, one) = a_pull_waiting_during_a_revocation(25).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished(), "it waits while the save lasts");
    held.finish_write(true);
    revoke.await.unwrap().unwrap_err();
    let answer = tokio::time::timeout(Duration::from_secs(5), waiting).await;
    let answer = answer.expect("woken by the release").unwrap();
    assert_eq!((answer.status, answer.body), (200, one.into_bytes()));
}

#[tokio::test]
async fn a_pull_whose_wait_ends_during_a_revocation_ends_with_204_before_the_event() {
    let (held, waiting, revoke, one) = a_pull_waiting_during_a_revocation(1).await;
    let answer = tokio::time::timeout(Duration::from_secs(5), waiting).await;
    let answer = answer.expect("answered at the end of its wait").unwrap();
    assert_eq!(answer.status, 204);
    // The cursor does not cover the event, which the pull did not get.
    assert_eq!(answer.cursor(), held.start);
    held.finish_write(true);
    revoke.await.unwrap().unwrap_err();
    let next = pull(
        &held.relay,
        &held.key,
        &format!("after={}", answer.cursor()),
    )
    .await;
    assert_eq!((next.status, next.body), (200, one.into_bytes()));
}

#[tokio::test]
async fn a_pull_waiting_during_a_revocation_ends_with_503_at_shutdown() {
    let (held, waiting, revoke, _) = a_pull_waiting_during_a_revocation(25).await;
    // Shutdown waits for the change being saved, so it runs beside it.
    let shutdown = tokio::spawn({
        let relay = Arc::clone(&held.relay);
        async move { relay.shutdown(Duration::ZERO).await }
    });
    let answer = tokio::time::timeout(Duration::from_secs(5), waiting).await;
    let answer = answer.expect("woken by the shutdown").unwrap();
    assert_eq!(
        (answer.status, answer.code()),
        (503, "SHUTTING_DOWN".into())
    );
    held.finish_write(false);
    revoke.await.unwrap().unwrap();
    shutdown.await.unwrap();
}

// ------------------------------------------- the targets change under an event (#434)

/// A relay record whose claims wait for the test: what an event waits for between its
/// first look at the targets and the queues.
struct GatedRecord {
    inner: crate::webhook::MemoryDeduper,
    entered: tokio::sync::Notify,
    open: tokio::sync::Semaphore,
}

impl GatedRecord {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: crate::webhook::MemoryDeduper::new(),
            entered: tokio::sync::Notify::new(),
            open: tokio::sync::Semaphore::new(0),
        })
    }
}

impl monobank_core::webhook::Deduper for GatedRecord {
    fn claim<'a>(
        &'a self,
        key: &'a str,
        lease: Duration,
    ) -> monobank_core::BoxFuture<'a, monobank_core::Result<monobank_core::webhook::Claim>> {
        Box::pin(async move {
            self.entered.notify_one();
            self.open.acquire().await.unwrap().forget();
            self.inner.claim(key, lease).await
        })
    }

    fn confirm<'a>(
        &'a self,
        key: &'a str,
    ) -> monobank_core::BoxFuture<'a, monobank_core::Result<()>> {
        self.inner.confirm(key)
    }

    fn release<'a>(
        &'a self,
        key: &'a str,
        token: &'a monobank_core::webhook::ClaimToken,
    ) -> monobank_core::BoxFuture<'a, monobank_core::Result<()>> {
        self.inner.release(key, token)
    }
}

const NEW_URL: &str = "https://tickets.example/new";

impl Held {
    /// `POST /personal/webhook` with `url` as the key.
    async fn set_webhook(&self, url: &str) {
        let body = format!(r#"{{"webHookUrl":"{url}"}}"#);
        let set = self.spawn_call(Method::POST, "/personal/webhook", &body);
        assert_eq!(set.await.unwrap(), 200);
    }

    /// The bank sends the event `id`, in a task.
    fn spawn_event(&self, id: &'static str) -> tokio::task::JoinHandle<String> {
        let relay = Arc::clone(&self.relay);
        tokio::spawn(async move { bank_sends(&relay, "jar", id).await })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_event_waiting_for_its_record_while_a_url_is_replaced_goes_to_the_new_one() {
    let record = GatedRecord::new();
    let held = held_with(Arc::<GatedRecord>::clone(&record)).await;
    let event = held.spawn_event("1");
    record.entered.notified().await;
    held.set_webhook(NEW_URL).await;
    record.open.add_permits(1);
    let one = event.await.unwrap().into_bytes();
    assert_eq!(held.wait_for_posts(1).await, [one]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*held.urls.lock().unwrap(), [NEW_URL], "to one address only");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_event_only_a_mailbox_wanted_goes_to_a_target_added_before_it_is_queued() {
    let record = GatedRecord::new();
    let held = held_with(Arc::<GatedRecord>::clone(&record)).await;
    held.set_webhook("").await;
    assert!(held.relay.targets().is_empty());
    let event = held.spawn_event("1");
    record.entered.notified().await;
    held.set_webhook(NEW_URL).await;
    record.open.add_permits(1);
    let one = event.await.unwrap().into_bytes();
    assert_eq!(held.wait_for_posts(1).await, std::slice::from_ref(&one));
    let pulled = pull(&held.relay, &held.key, &format!("after={}", held.start)).await;
    assert_eq!((pulled.status, pulled.body), (200, one));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_event_nobody_wants_any_more_is_relayed_when_it_is_delivered_again() {
    let record = GatedRecord::new();
    let held = held_with(Arc::<GatedRecord>::clone(&record)).await;
    let event = held.spawn_event("1");
    record.entered.notified().await;
    held.keys.revoke(held.id.clone()).await.unwrap();
    record.open.add_permits(1);
    event.await.unwrap();
    assert!(held.posted().is_empty());
    // The bank delivers it again (the app's handler failed), and now a target wants it.
    let api = held.relay.api.as_ref().unwrap();
    let key = issue_for_target(api, 1).await;
    let set = call(api, Method::POST, "/personal/webhook", &key, HOOK_BODY).await;
    assert_eq!(set.status, 200);
    record.open.add_permits(1);
    let one = bank_sends(&held.relay, "jar", "1").await.into_bytes();
    assert_eq!(held.wait_for_posts(1).await, [one]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_of_the_targets_waits_until_the_event_is_queued() {
    let held = held().await;
    let old = held.target();
    let (keys, relay) = (Arc::clone(&held.keys), Arc::clone(&held.relay));
    let (target, runtime) = (Arc::clone(&old), tokio::runtime::Handle::current());
    // Off the runtime: it holds a lock and waits.
    let queueing = tokio::task::spawn_blocking(move || {
        // The event has been given its target, and waits to be put in its queue.
        let queue = target.lock();
        let event = runtime.spawn({
            let relay = Arc::clone(&relay);
            async move { bank_sends(&relay, "jar", "1").await }
        });
        while relay.gate.try_write().is_ok() {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(100));
        let began = Arc::new(AtomicUsize::new(0));
        let change = runtime.spawn({
            let began = Arc::clone(&began);
            async move {
                keys.change_targets(move |_, _, _| {
                    began.fetch_add(1, Ordering::SeqCst);
                    Ok((Vec::new(), ()))
                })
                .await
            }
        });
        std::thread::sleep(Duration::from_millis(200));
        // It has not even seen the targets it is to change.
        let early = began.load(Ordering::SeqCst);
        drop(queue);
        (event, change, early)
    });
    let (event, change, early) = queueing.await.unwrap();
    event.await.unwrap();
    change.await.unwrap().unwrap();
    assert_eq!(early, 0, "the change began before the event was queued");
    assert!(old.lock().removed, "and is made after");
}

/// Puts a new target with its own URL and `sender` in the place of the only one: the
/// change `POST /personal/webhook` makes, without its limit of checks. `on_thread` runs on
/// the thread that makes the change.
async fn replace_target(
    keys: &Arc<super::keys::KeyStore>,
    sender: Sender,
    on_thread: impl FnOnce() + Send + 'static,
) -> Arc<super::super::Target> {
    let id = super::super::TargetId::random().unwrap();
    let url = format!("https://tickets.example/{}", id.as_str());
    let url = Url::parse(&url, false).unwrap();
    let target = Arc::new(super::super::Target::registered(id, url, sender));
    let new = Arc::clone(&target);
    keys.change_targets(move |_, _, mut list| {
        on_thread();
        list[0].target = new;
        Ok((list, ()))
    })
    .await
    .unwrap();
    target
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_racing_replaced_urls_are_each_queued_for_one_address() {
    const SENDERS: usize = 4;
    const EVENTS: usize = 200;
    let held = held().await;
    let mut targets = vec![held.target()];
    let sending: Vec<_> = (0..SENDERS)
        .map(|sender| {
            let relay = Arc::clone(&held.relay);
            tokio::spawn(async move {
                for n in 0..EVENTS {
                    bank_sends(&relay, "jar", &format!("e{sender}-{n}")).await;
                    tokio::task::yield_now().await;
                }
            })
        })
        .collect();
    let mut n = 0;
    while !sending.iter().all(tokio::task::JoinHandle::is_finished) {
        n += 1;
        let sender = held.target().sender.clone().unwrap();
        targets.push(replace_target(&held.keys, sender, || {}).await);
        tokio::task::yield_now().await;
    }
    for sender in sending {
        sender.await.unwrap();
    }
    // Each was sent, or dropped with the queue of the target it was replaced under.
    let settled = || {
        targets.iter().fold(0, |sum, target| {
            let (_, _, delivered, dropped) = target.counters();
            sum + delivered + dropped
        })
    };
    let events = (SENDERS * EVENTS) as u64;
    for _ in 0..200 {
        if settled() >= events {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(settled(), events, "over {n} replacements");
}

// ------------------------------------------- what is logged about dropped deliveries

#[tokio::test(start_paused = true)]
async fn every_event_queued_while_urls_are_replaced_is_delivered_or_in_a_warning() {
    const EVENTS: u64 = 400;
    let (relay, keys, _, _) = timing_out(&TestClock::new(), 1).await;
    let relay = Arc::new(relay);
    // Each attempt takes 7 ms, longer than four at a time keep up with; every fifth
    // event always fails.
    let delivered = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&delivered);
    let sender = Sender::Fake(Arc::new(move |_: &Url, forward: &super::super::Forward| {
        let body: Value = serde_json::from_slice(&forward.body).unwrap();
        let id = body["data"]["statementItem"]["id"].as_str().unwrap();
        let fails = id.parse::<u64>().unwrap() % 5 == 0;
        let seen = Arc::clone(&seen);
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(7)).await;
            if fails {
                return Sent::Retry(super::super::deliver::Failure::Timeout);
            }
            seen.fetch_add(1, Ordering::SeqCst);
            Sent::Delivered
        })
    }));
    let (lines, _guard) = log_lines();
    let replace = || {
        let lines = lines.clone();
        // What the change logs, it logs on its own thread.
        replace_target(&keys, sender.clone(), move || {
            std::mem::forget(tracing::subscriber::set_default(lines));
        })
    };
    replace().await;
    let sending = tokio::spawn({
        let relay = Arc::clone(&relay);
        async move {
            for n in 0..EVENTS {
                bank_sends(&relay, "jar", &n.to_string()).await;
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
    });
    while !sending.is_finished() {
        tokio::time::sleep(Duration::from_millis(37)).await;
        replace().await;
    }
    sending.await.unwrap();
    // One more round with nothing replaced: the third failures.
    for n in EVENTS..EVENTS + 10 {
        bank_sends(&relay, "jar", &n.to_string()).await;
    }
    tokio::time::sleep(Duration::from_secs(700)).await;
    let delivered = delivered.load(Ordering::SeqCst) as u64;
    let lost = lost(&lines);
    let failed = lines_with(&lines, "an event was dropped for a target");
    assert!(failed.iter().all(|line| line.contains("attempts=3")));
    let failed = failed.len() as u64;
    assert!(
        delivered > 0 && lost > 0 && failed > 0,
        "{delivered} {lost} {failed}"
    );
    assert_eq!(
        delivered + lost + failed,
        EVENTS + 10,
        "{delivered} {lost} {failed}"
    );
    relay.shutdown(Duration::from_secs(1)).await;
}

/// A job as the queue holds it.
fn job(body: &str) -> super::super::Job {
    super::super::Job {
        forward: Arc::new(super::super::Forward {
            body: body.as_bytes().to_vec(),
            x_sign: HeaderValue::from_static("s"),
            x_key_id: None,
            hops: 1,
        }),
        attempts: 0,
        not_before: Instant::now(),
        place: 0,
    }
}

#[tokio::test(start_paused = true)]
async fn deliveries_taken_just_before_their_target_goes_are_one_warning_with_their_number() {
    // `held`: a removal was being saved when they were taken.
    for (removed, held) in [(true, false), (true, true), (false, false), (false, true)] {
        let (relay, keys, _key, attempts) = timing_out(&TestClock::new(), 1).await;
        let target = Arc::clone(&keys.registrations(false)[0].target);
        target.lock().in_flight = 2;
        let taken = ["1", "2"].map(|id| job(&statement("jar", id, 1)));
        let sender = target.sender.clone().unwrap();
        let go = |job| {
            attempt(
                sender.clone(),
                Arc::clone(&target),
                Some(Arc::clone(&keys)),
                job,
            )
        };
        let (before, after) = if held {
            (Some(taken), None)
        } else {
            (None, Some(taken))
        };
        let mut ended = Vec::new();
        if held {
            target.hold();
        }
        for job in before.into_iter().flatten() {
            ended.push(go(job).await);
        }
        keys.change_targets(move |_, _, mut list| {
            if removed {
                list.clear();
            } else {
                list[0].paused = true;
            }
            Ok((list, ()))
        })
        .await
        .unwrap();
        target.lock().held = 0;
        for job in after.into_iter().flatten() {
            ended.push(go(job).await);
        }
        let (lines, _guard) = log_lines();
        let mut ended = ended.into_iter();
        let first = ended.next().unwrap();
        settle(&target, Some(&keys), first, || ended.next());
        let said = lines_with(&lines, target.id().as_str());
        assert_eq!(said.len(), 1, "{removed} {held}: {said:?}");
        assert!(said[0].starts_with("WARN"), "{said:?}");
        assert!(said[0].contains("lost=2"), "{said:?}");
        let word = if removed { "removed" } else { "paused" };
        assert!(said[0].contains(word), "{said:?}");
        assert_eq!(target.counters(), (0, 0, 0, 2));
        assert_eq!(attempts.load(Ordering::SeqCst), 0);
        relay.shutdown(Duration::from_secs(1)).await;
    }
}

/// A subscriber as an app may have: on a `warn` it reads the relay. It does so on another
/// thread and waits 1 s, so a lock still held is a failed test, not a hung one.
#[derive(Clone)]
struct Reader {
    relay: Arc<Relay>,
    keys: Arc<super::keys::KeyStore>,
    /// Each warning, and whether the relay could be read.
    seen: Arc<Mutex<Vec<(String, bool)>>>,
}

impl tracing::Subscriber for Reader {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() == tracing::Level::WARN
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let (relay, keys) = (Arc::clone(&self.relay), Arc::clone(&self.keys));
        let (done, read) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // Writing too: it also waits for a lock held only for reading.
            drop(keys.write());
            keys.mailboxes().keys();
            drop(relay.targets());
            done.send(()).ok();
        });
        let free = read.recv_timeout(Duration::from_secs(1)).is_ok();
        self.seen.lock().unwrap().push((line(event), free));
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn no_lock_is_held_while_a_warning_is_logged() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let clock = TestClock::new();
    let (relay, keys, key, _) = timing_out(&clock, 1).await;
    let relay = Arc::new(relay);
    let reader = Reader {
        relay: Arc::clone(&relay),
        keys: Arc::clone(&keys),
        seen: Arc::clone(&seen),
    };
    let guard = tracing::subscriber::set_default(reader.clone());
    let target = Arc::clone(&keys.registrations(false)[0].target);
    let refused = Sent::Refused(super::super::deliver::Failure::Timeout);
    settle(
        &target,
        Some(&keys),
        (job("1"), Attempted::Made(refused)),
        || None,
    );
    target.release().unwrap().write();
    // One more than the queue and the mailbox hold.
    assert_eq!(pull(&relay, &key, "").await.status, 204);
    target.hold();
    for n in 0..=super::super::MAX_QUEUED {
        bank_sends(&relay, "jar", &n.to_string()).await;
    }
    // What a filter dropped, written when the target is paused, and when it is idle again.
    target.lock().refused.add(RefusedBy::Filter, Instant::now());
    for paused in [true, false] {
        let reader = reader.clone();
        keys.change_targets(move |_, _, mut list| {
            // The rest of the change runs on this thread, one of the blocking pool.
            std::mem::forget(tracing::subscriber::set_default(reader));
            list[0].paused = paused;
            Ok((list, ()))
        })
        .await
        .unwrap();
    }
    let refused = Attempted::Skipped(RefusedBy::Key);
    settle(&target, Some(&keys), (job("2"), refused), || None);
    bank_sends(&relay, "jar", "last").await;
    expire_soon(&keys, &KeyId::parse(&key[4..14]).unwrap(), &clock).await;
    clock.advance(10);
    keys.drop_expired_now().await;
    drop(guard);

    // A queue lost at shutdown.
    let (relay, keys, _, _) = timing_out(&clock, 1).await;
    let relay = Arc::new(relay);
    let _guard = tracing::subscriber::set_default(Reader {
        relay: Arc::clone(&relay),
        keys: Arc::clone(&keys),
        seen: Arc::clone(&seen),
    });
    keys.registrations(false)[0].target.hold();
    bank_sends(&relay, "jar", "1").await;
    relay.shutdown(Duration::ZERO).await;

    let seen = seen.lock().unwrap();
    let held: Vec<_> = seen.iter().filter(|(_, free)| !free).collect();
    assert!(held.is_empty(), "logged with a lock held: {held:#?}");
    for text in [
        "an event was dropped for a target",
        "released that was not held",
        "the queue of a target is full",
        "holds 1024 events",
        "the target's filter",
        "the key's scope",
        "was paused",
        "removed, or its key",
        "the key was revoked or expired",
        "before the shutdown timeout",
    ] {
        assert!(
            seen.iter().any(|(line, _)| line.contains(text)),
            "{text}: {seen:#?}"
        );
    }
}

// ------------------------------------------- a key expires with a queue (#434)
//
// Nothing runs at the moment of the expiry: the first delivery due after it notices.

/// The events logged from now on, on this thread only.
fn log_lines() -> (Lines, tracing::subscriber::DefaultGuard) {
    // While there is only one subscriber, an event first logged by a thread without it is
    // turned off for every thread. A second one, never used, prevents that.
    static SECOND: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    SECOND.get_or_init(|| tracing::Dispatch::new(Lines::default()));
    let lines = Lines::default();
    let guard = tracing::subscriber::set_default(lines.clone());
    (lines, guard)
}

fn lines_with(lines: &Lines, text: &str) -> Vec<String> {
    let lines = lines.0.lock().unwrap();
    lines.iter().filter(|l| l.contains(text)).cloned().collect()
}

/// A relay whose targets always answer with a timeout, its key store, a key with
/// `targets` targets, and the attempts made.
async fn timing_out(
    clock: &TestClock,
    targets: u32,
) -> (Relay, Arc<super::keys::KeyStore>, String, Arc<AtomicUsize>) {
    let config = RelayApi::new(INGRESS).admin_secret(ADMIN.into());
    let mut api = api_with(config, None, clock);
    let attempts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&attempts);
    let sender = Sender::Fake(Arc::new(
        move |_url: &Url, _forward: &super::super::Forward| {
            seen.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Sent::Retry(super::super::deliver::Failure::Timeout) })
        },
    ));
    api.strict = sender.clone();
    api.privileged = sender;
    let key = issue_for_target(&api, targets).await;
    for n in 0..targets {
        let body = format!(r#"{{"webHookUrl":"https://tickets.example/{n}"}}"#);
        let set = call(&api, Method::POST, "/personal/webhook", &key, &body).await;
        assert_eq!(set.status, 200);
    }
    let keys = Arc::clone(&api.keys);
    (relay_with(api), keys, key, attempts)
}

/// Lets the key expire in 10 s.
async fn expire_soon(keys: &Arc<super::keys::KeyStore>, id: &KeyId, clock: &TestClock) {
    let at = jiff::Timestamp::from_second(clock.get() + 10).unwrap();
    let update = KeyUpdate::new().expires_at(Some(at));
    keys.update(id.clone(), update.into()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn the_first_retry_due_after_a_key_expired_drops_the_queues_of_all_its_targets() {
    let clock = TestClock::new();
    let (relay, keys, key, attempts) = timing_out(&clock, 2).await;
    let id = KeyId::parse(&key[4..14]).unwrap();
    for event in ["1", "2", "3"] {
        bank_sends(&relay, "jar", event).await;
        // The retries are due 10 s apart.
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    expire_soon(&keys, &id, &clock).await;
    let targets = keys.registrations(false);
    assert_eq!(targets.len(), 2);
    clock.advance(10);
    let (lines, _guard) = log_lines();
    // 30 s after the first attempt; its retry is due at 60 s, the next one at 70 s.
    tokio::time::sleep(Duration::from_secs(35)).await;
    assert_eq!(attempts.load(Ordering::SeqCst), 6, "no retry was sent");
    assert!(keys.registrations(false).is_empty(), "removed");
    assert_eq!(lines_with(&lines, "lost=").len(), 2, "one per target");
    for target in &targets {
        let id = target.target.id().as_str();
        let said = lines_with(&lines, id);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("WARN"), "{said:?}");
        assert!(said[0].contains("lost=3"), "{said:?}");
        assert_eq!(target.target.counters(), (0, 0, 0, 3));
    }
    // Their tasks have ended: nothing else keeps them.
    let left: Vec<_> = targets.iter().map(|t| Arc::downgrade(&t.target)).collect();
    drop(targets);
    assert!(left.iter().all(|target| target.strong_count() == 0));
    relay.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test(start_paused = true)]
async fn deliveries_taken_together_after_a_key_expired_are_all_in_the_one_number() {
    let clock = TestClock::new();
    let (relay, keys, key, attempts) = timing_out(&clock, 1).await;
    let id = KeyId::parse(&key[4..14]).unwrap();
    expire_soon(&keys, &id, &clock).await;
    let target = Arc::clone(&keys.registrations(false)[0].target);
    // Seven first attempts wait, more than are sent at a time.
    target.hold();
    for event in ["1", "2", "3", "4", "5", "6", "7"] {
        bank_sends(&relay, "jar", event).await;
    }
    clock.advance(10);
    let (lines, _guard) = log_lines();
    assert!(target.release().is_none());
    tokio::time::sleep(Duration::from_millis(10)).await;
    let said = lines_with(&lines, "lost=");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("lost=7"), "{said:?}");
    assert_eq!(target.counters(), (0, 0, 0, 7));
    assert_eq!(attempts.load(Ordering::SeqCst), 0);
    relay.shutdown(Duration::from_secs(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_expiry_being_saved_when_the_old_one_passes_wins_over_the_removal() {
    for fail in [false, true] {
        let held = held().await;
        expire_soon(&held.keys, &held.id, &held.clock).await;
        let target = held.target();
        target.hold();
        let one = bank_sends(&held.relay, "jar", "1").await.into_bytes();
        held.hold_the_next_write(fail);
        let update = tokio::spawn({
            let (keys, id) = (Arc::clone(&held.keys), held.id.clone());
            async move {
                keys.update(id, KeyUpdate::new().expires_at(None).into())
                    .await
            }
        });
        held.write_started().await;
        held.clock.advance(10);
        assert!(target.release().is_none());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(held.posted().is_empty(), "the old expiry has passed");
        assert_eq!(target.counters(), (1, 0, 0, 0), "it waits for the change");
        held.finish_write(fail);
        assert_eq!(update.await.unwrap().is_err(), fail);
        if fail {
            for _ in 0..100 {
                if held.keys.registrations(false).is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(held.keys.registrations(false).is_empty());
            assert_eq!(target.counters(), (0, 0, 0, 1));
            assert!(held.posted().is_empty());
        } else {
            assert_eq!(held.wait_for_posts(1).await, [one]);
        }
    }
}

// ------------------------------------------- what a changed filter drops (#439)

const SECOND: Duration = Duration::from_secs(1);

/// A relay with one target that always times out, and `events` events, 10 s apart: their
/// retries are due 60 s after each. It is 10 s after the last one.
struct Retrying {
    relay: Relay,
    keys: Arc<super::keys::KeyStore>,
    key: String,
    target: Arc<super::super::Target>,
    attempts: Arc<AtomicUsize>,
    lines: Lines,
    _guard: tracing::subscriber::DefaultGuard,
}

async fn retrying(events: usize) -> Retrying {
    let (relay, keys, key, attempts) = timing_out(&TestClock::new(), 1).await;
    for n in 0..events {
        bank_sends(&relay, "jar", &format!("PRIVATE-{n}")).await;
        tokio::time::sleep(10 * SECOND).await;
    }
    let target = Arc::clone(&keys.registrations(false)[0].target);
    let (lines, guard) = log_lines();
    Retrying {
        relay,
        keys,
        key,
        target,
        attempts,
        lines,
        _guard: guard,
    }
}

impl Retrying {
    /// Changes the target's own filter.
    async fn filter(&self, filter: Filter) {
        let lines = self.lines.clone();
        self.keys
            .change_targets(move |_, _, mut list| {
                // What the change logs, it logs on this thread.
                std::mem::forget(tracing::subscriber::set_default(lines));
                list[0].filter = filter;
                Ok((list, ()))
            })
            .await
            .unwrap();
    }

    /// The warnings so far, after a check that nothing else was logged and that they have
    /// no private data. As (the reason, the number).
    fn warnings(&self) -> Vec<(&'static str, u64)> {
        let lines = self.lines.0.lock().unwrap();
        let warnings = lines.iter().map(|line| {
            assert!(line.starts_with("WARN"), "{line}");
            let id = self.target.id().as_str();
            assert!(line.contains(id), "{line}");
            // Without the id: it is random, and may have a short word in it.
            let rest = line.replace(id, "<id>");
            for secret in ["PRIVATE", "tickets.example", "https", &self.key, "jar"] {
                assert!(!rest.contains(secret), "{secret} in {line}");
            }
            let one = Lines(Arc::new(Mutex::new(vec![line.clone()])));
            let reason = match line {
                line if line.contains("reason=\"the target's filter\"") => "filter",
                line if line.contains("reason=\"the key's scope\"") => "key",
                _ => "gone",
            };
            (reason, lost(&one))
        });
        warnings.collect()
    }

    async fn stop(self) {
        self.relay.shutdown(SECOND).await;
    }
}

/// A filter the events of these tests do not pass.
fn debits() -> Filter {
    Filter::default().direction(Direction::Debit)
}

#[tokio::test(start_paused = true)]
async fn what_a_changed_filter_or_scope_drops_is_one_warning_with_the_number() {
    for scope in [false, true] {
        let relay = retrying(3).await;
        if scope {
            let id = KeyId::parse(&relay.key[4..14]).unwrap();
            let update = KeyUpdate::new().scope(debits());
            relay.keys.update(id, update.into()).await.unwrap();
        } else {
            relay.filter(debits()).await;
        }
        assert_eq!(relay.target.counters(), (3, 0, 0, 0), "dropped when due");
        tokio::time::sleep(100 * SECOND).await;
        let reason = if scope { "key" } else { "filter" };
        assert_eq!(relay.warnings(), [(reason, 3)]);
        assert_eq!(relay.target.counters(), (0, 0, 0, 3), "each counted once");
        assert_eq!(relay.attempts.load(Ordering::SeqCst), 3);
        relay.stop().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_filter_widened_again_before_the_retries_loses_and_logs_nothing() {
    let relay = retrying(2).await;
    relay.filter(debits()).await;
    tokio::time::sleep(10 * SECOND).await;
    relay.filter(Filter::default()).await;
    tokio::time::sleep(100 * SECOND).await;
    assert_eq!(relay.attempts.load(Ordering::SeqCst), 4, "both sent again");
    assert_eq!(relay.target.counters(), (2, 0, 0, 0));
    assert_eq!(relay.warnings(), []);
    relay.stop().await;
}

#[tokio::test(start_paused = true)]
async fn close_changes_share_a_warning_and_a_later_one_has_its_own() {
    let relay = retrying(3).await;
    relay.filter(debits()).await;
    // 65 s after the first event: its retry was due.
    tokio::time::sleep(35 * SECOND).await;
    assert_eq!(relay.target.counters(), (2, 0, 0, 1));
    assert_eq!(relay.warnings(), [], "more may come");
    relay.filter(debits().accounts(["other"])).await;
    tokio::time::sleep(100 * SECOND).await;
    assert_eq!(relay.warnings(), [("filter", 3)]);
    // The next change, once nothing was left of the ones before.
    relay.filter(Filter::default()).await;
    bank_sends(&relay.relay, "jar", "4").await;
    tokio::time::sleep(SECOND).await;
    relay.filter(debits()).await;
    tokio::time::sleep(100 * SECOND).await;
    assert_eq!(relay.warnings(), [("filter", 3), ("filter", 1)]);
    assert_eq!(relay.target.counters(), (0, 0, 0, 4));
    relay.stop().await;
}

#[tokio::test(start_paused = true)]
async fn the_targets_filter_and_the_keys_permissions_are_counted_apart() {
    let relay = retrying(3).await;
    relay.filter(debits()).await;
    tokio::time::sleep(35 * SECOND).await;
    relay.filter(Filter::default()).await;
    let id = KeyId::parse(&relay.key[4..14]).unwrap();
    let update = KeyUpdate::new().scope(debits());
    relay.keys.update(id, update.into()).await.unwrap();
    tokio::time::sleep(100 * SECOND).await;
    assert_eq!(relay.warnings(), [("filter", 1), ("key", 2)]);
    assert_eq!(relay.target.counters(), (0, 0, 0, 3));
    relay.stop().await;
}

#[tokio::test(start_paused = true)]
async fn what_a_filter_dropped_is_logged_when_the_target_goes_or_the_relay_stops() {
    for shutdown in [false, true] {
        let relay = retrying(3).await;
        relay.filter(debits()).await;
        tokio::time::sleep(35 * SECOND).await;
        assert_eq!(relay.warnings(), []);
        if shutdown {
            relay.relay.shutdown(SECOND).await;
            let lines = relay.lines.0.lock().unwrap();
            let mut filter = lines.iter().filter(|line| line.contains("target's filter"));
            assert!(filter.next().unwrap().contains("lost=1"), "{lines:?}");
            assert!(filter.next().is_none() && lines.len() == 2, "{lines:?}");
        } else {
            let lines = relay.lines.clone();
            relay
                .keys
                .change_targets(move |_, _, _| {
                    std::mem::forget(tracing::subscriber::set_default(lines));
                    Ok((Vec::new(), ()))
                })
                .await
                .unwrap();
            assert_eq!(relay.warnings(), [("filter", 1), ("gone", 2)]);
        }
        assert_eq!(relay.target.counters(), (0, 0, 0, 3));
        if !shutdown {
            relay.stop().await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_delivery_being_sent_when_the_filter_changes_is_in_the_same_warning() {
    let relay = retrying(0).await;
    let sender = Sender::Fake(Arc::new(|_: &Url, _: &super::super::Forward| {
        Box::pin(async {
            tokio::time::sleep(4 * SECOND).await;
            Sent::Retry(super::super::deliver::Failure::Timeout)
        })
    }));
    let target = replace_target(&relay.keys, sender, || {}).await;
    let relay = Retrying { target, ..relay };
    // Its retry is due at 64 s.
    bank_sends(&relay.relay, "jar", "1").await;
    tokio::time::sleep(62 * SECOND).await;
    // Sent from 62 s to 66 s, with a retry at 126 s.
    bank_sends(&relay.relay, "jar", "2").await;
    tokio::time::sleep(SECOND).await;
    relay.filter(debits()).await;
    tokio::time::sleep(SECOND + SECOND / 2).await;
    assert_eq!(
        relay.target.counters(),
        (0, 1, 0, 1),
        "the first is dropped"
    );
    assert_eq!(relay.warnings(), [], "the second may be too");
    tokio::time::sleep(70 * SECOND).await;
    assert_eq!(relay.warnings(), [("filter", 2)]);
    assert_eq!(relay.target.counters(), (0, 0, 0, 2));
    relay.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_target_that_is_never_idle_logs_what_a_filter_dropped_after_605_seconds() {
    let relay = retrying(1).await;
    relay.filter(Filter::default().min_amount(200)).await;
    // An event the new filter lets through every second: some always wait. The one event
    // it refuses is due 60 s after it came, 50 s from now.
    let send = async |from: u32, to: u32| {
        for n in from..to {
            let body = statement("jar", &format!("after-{n}"), 300);
            let event = body.as_bytes();
            relay
                .relay
                .relay(&signed(), event, None, 30 * SECOND, Instant::now())
                .await
                .unwrap();
            tokio::time::sleep(SECOND).await;
        }
    };
    send(0, 50 + 604).await;
    assert_eq!(relay.target.counters().3, 1);
    assert_eq!(relay.warnings(), [], "604 s after the loss");
    send(50 + 604, 50 + 607).await;
    assert!(relay.target.counters().0 > 0);
    assert_eq!(relay.warnings(), [("filter", 1)]);
}

// ------------------------------------------- the task of a removed target (#427)

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removed_target_is_dropped_with_its_task() {
    let held = held().await;
    bank_sends(&held.relay, "jar", "1").await;
    assert_eq!(held.wait_for_posts(1).await.len(), 1);
    let target = Arc::downgrade(&held.target());
    held.set_webhook("").await;
    for _ in 0..200 {
        if target.strong_count() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(target.strong_count(), 0, "nothing keeps it");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_during_a_target_removal_whose_save_fails_are_delivered_after_it() {
    let held = held().await;
    held.hold_the_next_write(true);
    let remove = tokio::spawn({
        let relay = Arc::clone(&held.relay);
        let path = format!("/relay/v1/targets/{}", held.target);
        let key = held.key.clone();
        async move {
            relay
                .serve(Method::DELETE, &path, &token(&key), b"", None)
                .await
                .status()
                .as_u16()
        }
    });
    held.writer.entered.notified().await;
    let one = bank_sends(&held.relay, "jar", "1").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        held.posted().is_empty(),
        "nothing is delivered while it is saved"
    );
    held.writer.open_once();
    assert_eq!(remove.await.unwrap(), 500);
    assert_eq!(held.wait_for_posts(1).await, vec![one.into_bytes()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_target_whose_removal_panics_while_saved_is_released() {
    let held = held().await;
    held.writer.panic.store(true, Ordering::SeqCst);
    let path = format!("/relay/v1/targets/{}", held.target);
    let removed = held
        .relay
        .serve(Method::DELETE, &path, &token(&held.key), b"", None)
        .await;
    assert_eq!(removed.status(), 500);
    held.writer.panic.store(false, Ordering::SeqCst);
    let one = bank_sends(&held.relay, "jar", "1").await;
    assert_eq!(held.wait_for_posts(1).await, vec![one.into_bytes()]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_whose_revocation_panics_while_saved_works_again_and_its_target_is_released() {
    let held = held().await;
    held.writer.panic.store(true, Ordering::SeqCst);
    held.keys.revoke(held.id.clone()).await.unwrap_err();
    held.writer.panic.store(false, Ordering::SeqCst);
    let answer = pull(&held.relay, &held.key, "").await;
    // `204`: accepted, and nothing in the mailbox.
    assert_eq!(answer.status, 204, "the key works again");
    let one = bank_sends(&held.relay, "jar", "1").await;
    assert_eq!(held.wait_for_posts(1).await, vec![one.into_bytes()]);
    // And it can be revoked again.
    held.keys.revoke(held.id.clone()).await.unwrap();
    assert!(held.relay.targets().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_during_a_target_removal_that_is_saved_are_dropped() {
    let held = held().await;
    held.hold_the_next_write(false);
    let remove = tokio::spawn({
        let relay = Arc::clone(&held.relay);
        let path = format!("/relay/v1/targets/{}", held.target);
        let key = held.key.clone();
        async move {
            relay
                .serve(Method::DELETE, &path, &token(&key), b"", None)
                .await
                .status()
                .as_u16()
        }
    });
    held.writer.entered.notified().await;
    bank_sends(&held.relay, "jar", "1").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    held.writer.open_once();
    assert_eq!(remove.await.unwrap(), 204);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(held.posted().is_empty(), "the removed target got nothing");
    // The key's mailbox is not touched by a target's removal.
    let pulled = pull(&held.relay, &held.key, &format!("after={}", held.start)).await;
    assert_eq!(pulled.status, 200);
}

#[tokio::test(start_paused = true)]
async fn a_pull_whose_client_goes_away_frees_the_keys_place() {
    let api = admin_api();
    let key = issue_for_target(&api, 1).await;
    let relay = relay_with(api);
    let mut first = Box::pin(pull(&relay, &key, "wait=25"));
    let waiting =
        std::future::poll_fn(|cx| std::task::Poll::Ready(first.as_mut().poll(cx).is_pending()))
            .await;
    assert!(waiting);
    assert_eq!(pull(&relay, &key, "").await.status, 409);
    drop(first);
    assert_eq!(pull(&relay, &key, "").await.status, 204);
}

fn err_text(pulled: &Pulled) -> String {
    serde_json::from_slice::<Value>(&pulled.body).unwrap()["errText"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test(start_paused = true)]
async fn a_key_that_expires_during_a_wait_gets_403_when_the_wait_ends() {
    let clock = TestClock::new();
    let api = api_with(
        RelayApi::new(INGRESS).admin_secret(ADMIN.into()),
        None,
        &clock,
    );
    let request = KeyRequest::new("device")
        .scope(Filter::default().accounts(["jar"]))
        .expires_at(jiff::Timestamp::from_second(clock.get() + 10).unwrap());
    let key = api.keys.issue(request.into()).await.unwrap();
    let key = key.key.expose_secret().to_owned();
    let relay = Arc::new(relay_with(api));
    let started = Instant::now();
    let waiting = {
        let (relay, key) = (Arc::clone(&relay), key.clone());
        tokio::spawn(async move { pull(&relay, &key, "wait=20").await })
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    clock.advance(60);
    let answer = waiting.await.unwrap();
    assert_eq!((answer.status, answer.code()), (403, "FORBIDDEN".into()));
    assert_eq!(err_text(&answer), "the credential is not accepted");
    assert_eq!(
        started.elapsed(),
        Duration::from_secs(20),
        "noticed at the wait's end"
    );
}

#[tokio::test(start_paused = true)]
async fn an_explicit_wait_of_0_answers_at_once() {
    let api = admin_api();
    let key = issue_for_target(&api, 1).await;
    let relay = relay_with(api);
    let started = Instant::now();
    let answer = pull(&relay, &key, "wait=0").await;
    assert_eq!(answer.status, 204);
    assert_eq!(started.elapsed(), Duration::ZERO);
}

#[tokio::test]
async fn the_query_errors_over_the_api_have_one_order_and_their_texts() {
    let api = admin_api();
    let key = issue_for_target(&api, 1).await;
    let relay = relay_with(api);
    for (query, want) in [
        ("x=%ff", "the query has a malformed escape"),
        ("wait=99&after=x&y=%zz", "the query has a malformed escape"),
        ("y=%zz&after=x&wait=99", "the query has a malformed escape"),
        ("wait=99&after=x", "the parameter \"after\" is not a cursor"),
        ("after=x&wait=99", "the parameter \"after\" is not a cursor"),
        (
            "after=aaaaaaaaaaaaaaaa.%2B1",
            "the parameter \"after\" is not a cursor",
        ),
        ("wait=99", "the parameter \"wait\" must be 0 to 25"),
    ] {
        let answer = pull(&relay, &key, query).await;
        assert_eq!(
            (answer.status, answer.code()),
            (400, "BAD_REQUEST".into()),
            "{query}"
        );
        assert_eq!(err_text(&answer), want, "{query}");
    }
}

#[tokio::test]
async fn the_byte_cap_drops_the_oldest_and_the_gap_shows_it() {
    let one_body = statement("jar", "1", 100).len();
    // Room for one body and a half: each new event pushes the one before out.
    let api = api(RelayApi::new(INGRESS)
        .admin_secret(ADMIN.into())
        .max_pull_bytes(one_body * 3 / 2));
    let key = issue_for_target(&api, 1).await;
    let relay = relay_with(api);
    let start = pull(&relay, &key, "").await.cursor();
    let (epoch, _) = start.split_once('.').unwrap();
    bank_sends(&relay, "jar", "1").await;
    bank_sends(&relay, "jar", "2").await;
    let three = bank_sends(&relay, "jar", "3").await;
    let answer = pull(&relay, &key, &format!("after={start}")).await;
    assert_eq!(
        (answer.status, answer.body.as_slice(), answer.cursor()),
        (200, three.as_bytes(), format!("{epoch}.3")),
        "1 and 2 were dropped: the device sees 3 after 0"
    );
    let done = pull(&relay, &key, &format!("after={epoch}.3")).await;
    assert_eq!((done.status, done.cursor()), (204, format!("{epoch}.3")));
}

// ---------------------------------------------------------------- unknown field names
//
// go-monobank-sdk PR #421 (TestUnknownFieldNameIsQuotedAsJSON): the text quotes the name
// as a JSON string (RFC 8259, section 7), cut to 64 characters before escaping, in body
// errors and filter errors alike. U+2028 and U+2029 are escaped as Go's encoder does,
// so a log viewer that takes them for line ends shows one line. Since #368 (agreed with
// go-monobank-sdk, 2026-12-24; its #500) the whole hidden set of the bank-error text is
// escaped, invisible characters such as U+200B included, not only controls.

#[tokio::test]
async fn an_unknown_field_name_is_quoted_as_json_in_every_error() {
    let api = admin_api();
    let issued = api.keys.issue(KeyRequest::new("bot").into()).await.unwrap();
    let id = issued.info.id.as_str().to_owned();
    let cases: Vec<(&str, String, String)> = vec![
        ("plain", "Admin".into(), r#""Admin""#.into()),
        ("empty", String::new(), r#""""#.into()),
        (
            "quote and control character",
            r#"a\"b\u0001"#.into(),
            r#""a\"b\u0001""#.into(),
        ),
        ("backslash", r"a\\b".into(), r#""a\\b""#.into()),
        (
            "short escapes",
            r"\b\f\n\r\t".into(),
            r#""\b\f\n\r\t""#.into(),
        ),
        (
            "last control character",
            r"\u001F".into(),
            r#""\u001f""#.into(),
        ),
        (
            "not escaped by HTML rules",
            "<a>&'/".into(),
            r#""<a>&'/""#.into(),
        ),
        // serde_json leaves these raw: a terminal or log viewer may act on DEL and the C1
        // controls (U+0085 NEL among them), and a zero width space is not seen.
        (
            "DEL, C1 controls and a zero width space",
            "\u{7f}\u{80}\u{85}\u{9f}\u{200b}".into(),
            r#""\u007f\u0080\u0085\u009f\u200b""#.into(),
        ),
        ("a backtick", "a`b".into(), "\"a`b\"".into()),
        (
            "line and paragraph separators",
            "a\u{2028}b\u{2029}".into(),
            r#""a\u2028b\u2029""#.into(),
        ),
        ("Cyrillic and emoji", "жук 🐞".into(), "\"жук 🐞\"".into()),
        (
            "64 letters",
            "ж".repeat(64),
            format!("\"{}\"", "ж".repeat(64)),
        ),
        (
            "40 letters of two bytes",
            "ж".repeat(40),
            format!("\"{}\"", "ж".repeat(40)),
        ),
        (
            "65 characters",
            format!("{}x", "ж".repeat(64)),
            format!("\"{}\"", "ж".repeat(64)),
        ),
        (
            "cut before escaping",
            r"\u0001".repeat(65),
            format!("\"{}\"", r"\u0001".repeat(64)),
        ),
    ];
    for (test, name, want) in cases {
        let member = format!(r#"{{"{name}":1}}"#);
        let key_path = format!("/relay/v1/keys/{id}");
        let requests = [
            (
                Method::POST,
                "/relay/v1/keys",
                member.clone(),
                "BAD_REQUEST",
            ),
            (
                Method::PATCH,
                key_path.as_str(),
                member.clone(),
                "BAD_REQUEST",
            ),
            (
                Method::POST,
                "/relay/v1/keys",
                format!(r#"{{"scope":{member}}}"#),
                "BAD_FILTER",
            ),
            (
                Method::POST,
                "/personal/webhook",
                member.clone(),
                "BAD_REQUEST",
            ),
            (
                Method::POST,
                "/relay/v1/targets",
                member.clone(),
                "BAD_REQUEST",
            ),
            (
                Method::POST,
                "/relay/v1/targets",
                format!(r#"{{"filter":{member}}}"#),
                "BAD_FILTER",
            ),
        ];
        for (method, path, body, error_code) in requests {
            let answer = call(&api, method.clone(), path, ADMIN, &body).await;
            assert_eq!(
                (answer.status, code(&answer)),
                (400, error_code),
                "{test}: {method} {path}"
            );
            assert_eq!(
                answer.headers["content-type"], "application/json",
                "{test}: {method} {path}"
            );
            assert_eq!(
                answer.body["errText"],
                format!("unknown field {want}"),
                "{test}: {method} {path} {error_code}"
            );
        }
        let filter = Filter::from_json(member.as_bytes()).unwrap_err();
        assert_eq!(
            filter.to_string(),
            format!("unknown field {want}"),
            "{test}: Filter::from_json"
        );
    }
}

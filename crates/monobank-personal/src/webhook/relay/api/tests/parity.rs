//! What go-monobank-sdk's relay did better (#458). Expected values: the issue and
//! `plans/webhook-relay.md`, which go-monobank-sdk follows too.

use super::*;

/// 9999-12-30T22:00:00Z: the last second `jiff::Timestamp` holds in every time zone.
const LATEST: i64 = 253_402_207_200;

fn err_text(answer: &Answer) -> &str {
    answer.body["errText"].as_str().unwrap_or("")
}

#[tokio::test]
async fn max_targets_is_never_less_than_the_slots_in_use() {
    const TOO_FEW: &str = "maxTargets is less than the targets the key has; remove some first";
    let path = temp_file("slots-in-use");
    let clock = TestClock::new();
    let config = || {
        RelayApi::new(INGRESS)
            .admin_secret(ADMIN.into())
            .state_file(&path)
    };
    let mut api = api_with(config(), None, &clock);
    fake_targets(&mut api, Sent::Delivered);
    let key = issue_for_target(&api, 3).await;
    // Another key's targets and the admin's do not count.
    let other = issue_for_target(&api, 3).await;
    for (credential, url) in [
        (&key, "https://one.example/"),
        (&key, "https://two.example/"),
        (&other, "https://three.example/"),
        (&other, "https://four.example/"),
        (&other, "https://five.example/"),
    ] {
        let body = format!(r#"{{"webHookUrl":"{url}"}}"#);
        let answer = call(&api, Method::POST, "/personal/webhook", credential, &body).await;
        assert_eq!(answer.status, 200, "{url}");
    }
    let one = format!("/relay/v1/keys/{}", &key[4..14]);
    let before = std::fs::read(&path).unwrap();
    let body = r#"{"name":"renamed","maxTargets":1}"#;
    let answer = call(&api, Method::PATCH, &one, ADMIN, body).await;
    assert_eq!(
        (answer.status, code(&answer), err_text(&answer)),
        (400, "BAD_REQUEST", TOO_FEW)
    );
    assert_eq!(std::fs::read(&path).unwrap(), before, "nothing changed");
    let id = KeyId::parse(&key[4..14]).unwrap();
    let error = api
        .keys
        .update(id.clone(), KeyUpdate::new().max_targets(1).into())
        .await
        .unwrap_err();
    assert!(matches!(error, KeyError::Invalid(_)), "{error:?}");
    assert_eq!(error.code(), "BAD_REQUEST");

    let answer = call(&api, Method::PATCH, &one, ADMIN, r#"{"maxTargets":2}"#).await;
    assert_eq!(answer.status, 200, "as many as the key has");
    assert_eq!(answer.body["maxTargets"], 2);

    // A target held back at the start takes its slot too.
    drop(api);
    edit_state(&path, |state| {
        state["targets"][1]["url"] = json!("http://two.example/");
    });
    let mut api = api_with(config(), None, &clock);
    fake_targets(&mut api, Sent::Delivered);
    let list = targets_of(&call(&api, Method::GET, "/relay/v1/targets", &key, "").await);
    assert_eq!(list[1]["paused"], true);
    let answer = call(&api, Method::PATCH, &one, ADMIN, r#"{"maxTargets":1}"#).await;
    assert_eq!((answer.status, err_text(&answer)), (400, TOO_FEW));

    let target = format!("/relay/v1/targets/{}", list[1]["id"].as_str().unwrap());
    let gone = call(&api, Method::DELETE, &target, &key, "").await;
    assert_eq!(gone.status, 204);
    let answer = call(&api, Method::PATCH, &one, ADMIN, r#"{"maxTargets":1}"#).await;
    assert_eq!(answer.status, 200);
    let answer = call(
        &api,
        Method::PATCH,
        "/relay/v1/keys/abcdefgh23",
        ADMIN,
        r#"{"maxTargets":1}"#,
    )
    .await;
    assert_eq!(answer.status, 404);
}

#[tokio::test]
async fn an_expiry_is_answered_as_it_is_kept_up_to_the_latest_one() {
    assert_eq!(jiff::Timestamp::MAX.as_second(), LATEST);
    let api = admin_api();
    let body = format!(r#"{{"expiresAt":{LATEST}}}"#);
    let issued = call(&api, Method::POST, "/relay/v1/keys", ADMIN, &body).await;
    assert_eq!(issued.status, 200);
    let key = issued.body["key"].as_str().unwrap();
    let list = call(&api, Method::GET, "/relay/v1/keys", ADMIN, "").await;
    assert_eq!(list.body["keys"][0]["expiresAt"], LATEST);
    let whoami = call(&api, Method::GET, "/relay/v1/whoami", key, "").await;
    assert_eq!(whoami.body["expiresAt"], LATEST);
    let request = KeyRequest::new("").expires_at(jiff::Timestamp::MAX);
    let info = api.keys.issue(request.into()).await.unwrap().info;
    assert_eq!(
        info.expires_at.map(jiff::Timestamp::as_second),
        Some(LATEST)
    );

    let one = format!("/relay/v1/keys/{}", issued.body["id"].as_str().unwrap());
    let body = format!(r#"{{"expiresAt":{}}}"#, LATEST + 1);
    for (method, path) in [
        (Method::POST, "/relay/v1/keys"),
        (Method::PATCH, one.as_str()),
    ] {
        let answer = call(&api, method, path, ADMIN, &body).await;
        assert_eq!(answer.status, 400);
        assert_eq!(err_text(&answer), "expiresAt must be at most 253402207200");
    }
}

fn key_in_file(id: &str, expires_at: &str) -> String {
    let digest = super::super::super::super::event::hex(&super::super::keys::sha256(id.as_bytes()));
    format!(
        r#"{{"id":"{id}","sha256":"{digest}","name":"","scope":{{}},"maxTargets":1,"expiresAt":{expires_at},"createdAt":1,"lastUsedAt":null}}"#
    )
}

#[tokio::test]
async fn the_expiry_of_a_state_file_is_bounded() {
    let path = temp_file("expiry-bounds");
    let load = |expires_at: &str| {
        let file = format!(
            r#"{{"version":1,"keys":[{},{}]}}"#,
            key_in_file("abcdefgh23", expires_at),
            key_in_file("bcdefgh234", "null")
        );
        std::fs::write(&path, file).unwrap();
        RelayApi::new(INGRESS)
            .state_file(&path)
            .build_with(None, Arc::new(|| 1_800_000_000))
    };
    // Written by a version whose latest expiry was the end of the year 9999.
    for later in ["253402207200", "253402207201", "253402300799"] {
        let api = load(later).unwrap();
        let info = api.keys.list().remove(0);
        assert_eq!(info.id.as_str(), "abcdefgh23");
        assert_eq!(
            info.expires_at.map(jiff::Timestamp::as_second),
            Some(LATEST),
            "{later}"
        );
        // And written so at the next change.
        api.keys.issue(KeyRequest::new("").into()).await.unwrap();
        let state: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let saved = state["keys"].as_array().unwrap();
        let saved = saved.iter().find(|key| key["id"] == "abcdefgh23").unwrap();
        assert_eq!(saved["expiresAt"], LATEST, "{later}");
    }
    for negative in ["-1", "-253402207200", "-9223372036854775808"] {
        let error = load(negative).expect_err(negative).to_string();
        assert!(error.contains("key 0"), "{error}");
        assert!(!error.contains(negative), "{error}");
    }
    let api = load("0").unwrap();
    let ids: Vec<String> = api
        .keys
        .list()
        .iter()
        .map(|key| key.id.to_string())
        .collect();
    assert_eq!(ids, ["bcdefgh234"], "zero is a time long past: expired");
}

#[tokio::test]
async fn a_key_of_a_state_file_says_when_it_expires() {
    let path = temp_file("expiry-missing");
    let load = |second: &str| {
        let first = key_in_file("abcdefgh23", "null");
        let file = format!(r#"{{"version":1,"keys":[{first},{second}]}}"#);
        std::fs::write(&path, file).unwrap();
        RelayApi::new(INGRESS)
            .state_file(&path)
            .build_with(None, Arc::new(|| 1_800_000_000))
    };
    let whole = key_in_file("bcdefgh234", "null").replace(r#""name":"""#, r#""name":"Private""#);
    // `null` is a key that never expires.
    let api = load(&whole).unwrap();
    let keys = api.keys.list();
    assert_eq!(keys.len(), 2);
    assert!(keys.iter().all(|key| key.expires_at.is_none()));
    // Without the field nobody said so: the file is refused.
    let missing = whole.replace(r#""expiresAt":null,"#, "");
    assert_ne!(missing, whole);
    let error = load(&missing).expect_err("no expiresAt").to_string();
    assert!(
        error.contains(r#"key bcdefgh234: the field "expiresAt" is missing"#),
        "{error}"
    );
    let digest = whole.split('"').nth(7).unwrap();
    assert_eq!(digest.len(), 64);
    for value in [digest, "Private"] {
        assert!(!error.contains(value), "{error}");
    }
    // What is not a key id is a value like any other.
    let error = load(&missing.replace("bcdefgh234", "not-an-id")).expect_err("a wrong id");
    assert!(!error.to_string().contains("not-an-id"), "{error}");
}

#[test]
fn the_right_most_hop_is_read_after_a_hop_of_other_bytes() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let proxies = [IpNet::parse("10.0.0.0/8").unwrap()];
    for (value, want) in [
        (
            b"\xffbad, 203.0.113.9".as_slice(),
            ClientAddr::Known(ip("203.0.113.9")),
        ),
        (
            "п, 203.0.113.9, 10.0.0.2".as_bytes(),
            ClientAddr::Known(ip("203.0.113.9")),
        ),
        (
            b"203.0.113.9, \xff".as_slice(),
            ClientAddr::UnknownVia(ip("10.0.0.1")),
        ),
        (
            b"203.0.113.9, \xff, 10.0.0.2".as_slice(),
            ClientAddr::UnknownVia(ip("10.0.0.2")),
        ),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_bytes(value).unwrap());
        assert_eq!(
            client_addr(Some(ip("10.0.0.1")), &headers, &proxies),
            want,
            "{}",
            String::from_utf8_lossy(value)
        );
    }
}

/// The ingress is compared with the targets, so its host and port have one spelling, the
/// one a target added over HTTP must have.
#[test]
fn the_host_and_the_port_of_the_ingress_are_written_as_for_targets() {
    let build = |url: &str| {
        RelayApi::new(url)
            .build_with(None, Arc::new(|| 0))
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    const V6: &str = "an IPv6 address in canonical form";
    const PORT: &str = "the port must be a number without leading zeros";
    for (refused, rule, accepted) in [
        (
            "https://[2606:4700:0:0::1111]/s3cret",
            V6,
            "https://[2606:4700::1111]/s3cret",
        ),
        (
            "https://relay.example:0443/s3cret",
            PORT,
            "https://relay.example:443/s3cret",
        ),
        (
            "https://relay.example:08443/s3cret",
            PORT,
            "https://relay.example:8443/s3cret",
        ),
        (
            "https://relay.example:/s3cret",
            "the port is empty",
            "https://relay.example/s3cret",
        ),
        (
            "https://b\u{fc}cher.example/s3cret",
            "the host must be ASCII, a name in its xn-- form",
            "https://xn--bcher-kva.example/s3cret",
        ),
    ] {
        let error = build(refused).expect_err(refused);
        assert!(error.contains("the ingress URL"), "{refused}: {error}");
        assert!(error.contains(rule), "{refused}: {error}");
        assert!(!error.contains("s3cret"), "{refused}: {error}");
        assert_eq!(build(accepted), Ok(()), "{accepted}");
    }
    // What only a target may not be: a local address, any port, plain http.
    for local in [
        "http://127.0.0.1:80/hook",
        "http://[::1]:3000/hook",
        "http://localhost:1/hook",
        "https://10.0.0.7:65535/hook",
        "https://RELAY.example./hook",
    ] {
        assert_eq!(build(local), Ok(()), "{local}");
    }
}

/// The clients of both SDKs refuse such a token, so it could never arrive.
#[test]
fn an_admin_secret_no_client_would_send_is_refused_at_build() {
    let build = |secret: &str| {
        RelayApi::new(INGRESS)
            .admin_secret(secret.into())
            .build_with(None, Arc::new(|| 0))
            .map(|_| ())
            .map_err(|error| error.to_string())
    };
    const ENDS: &str = "whitespace at its start or end";
    const ASCII: &str = "other than visible ASCII";
    let word = "s3cret".repeat(6);
    for (secret, want) in [
        (" ".repeat(40), ENDS),
        (format!(" {word}"), ENDS),
        (format!("{word} "), ENDS),
        (format!("\t{word}"), ENDS),
        (format!("{word}\t"), ENDS),
        (format!("{word}\n"), ENDS),
        (format!("{word}\r\n"), ENDS),
        (format!("{word}\u{a0}"), ENDS),
        (format!("{word}\0{word}"), ASCII),
        (format!("{word}\n{word}"), ASCII),
        (format!("{word}\u{1b}"), ASCII),
        (format!("{word}\u{7f}"), ASCII),
        (format!("{word}ж{word}"), ASCII),
        ("секрет".repeat(6), ASCII),
    ] {
        let error = build(&secret).expect_err(&secret);
        assert!(error.contains(want), "{secret:?}: {error}");
        assert!(
            !error.contains("s3cret") && !error.contains("секрет"),
            "{error}"
        );
    }
    for secret in [
        word.clone(),
        format!("{word} {word}"),
        "!~#$%&'*+-.^_`|0123456789ABCDEFabcdef".to_owned(),
    ] {
        assert_eq!(build(&secret), Ok(()), "{secret:?}");
        assert!(HeaderValue::from_str(&secret).is_ok());
    }
}

#[test]
fn a_body_with_more_after_the_object_says_so() {
    for (body, want) in [
        ("{} {}", "the body has more than one JSON value"),
        (r#"{"name":"x"}x"#, "the body has more than one JSON value"),
        (r#"{"name":"x"}]"#, "the body has more than one JSON value"),
        (r#"{"name":"x""#, "the body is not valid JSON"),
        (r#"{"name" "x"}"#, "the body is not valid JSON"),
        ("[] {}", "the body must be a JSON object"),
        ("", "the body must be a JSON object"),
        (
            r#"{"name":"a","name":"b"} {}"#,
            "the body has a key more than once",
        ),
    ] {
        let error = read_key_fields(body.as_bytes()).unwrap_err();
        let super::super::body::BodyError::Request(text) = error else {
            panic!("{body}: {error:?}");
        };
        assert_eq!(text, want, "{body}");
    }
}

#[tokio::test]
async fn a_target_url_the_parser_would_read_otherwise_is_refused_and_held_back() {
    let path = temp_file("not-as-written");
    let clock = TestClock::new();
    let config = || {
        RelayApi::new(INGRESS)
            .admin_secret(ADMIN.into())
            .state_file(&path)
    };
    let bad = [
        "https://t.example/a/../s3cret",
        "https://t.example/./s3cret",
        "https://t.example/%2e%2E/s3cret",
        "https://t.example/a\\s3cret",
        "https://t.example/s3cret?a=%zz",
        "https://t.example/s3\u{a0}cret",
        "https://t.example/s3\u{2028}cret",
    ];
    let mut api = api_with(config(), None, &clock);
    let gets = fake_targets(&mut api, Sent::Delivered);
    let key = issue_for_target(&api, 1).await;
    for url in bad {
        let body = json!({ "webHookUrl": url }).to_string();
        let answer = call(&api, Method::POST, "/personal/webhook", &key, &body).await;
        assert_eq!(
            (answer.status, code(&answer)),
            (400, "BAD_REQUEST"),
            "{url:?}"
        );
        assert!(!err_text(&answer).contains("s3"), "{url:?}");
    }
    assert_eq!(gets.load(Ordering::SeqCst), 0);
    assert!(api.registrations(true).is_empty());
    let answer = call(&api, Method::POST, "/personal/webhook", &key, HOOK_BODY).await;
    assert_eq!(answer.status, 200);
    drop(api);

    let file = std::fs::read(&path).unwrap();
    for url in bad {
        std::fs::write(&path, &file).unwrap();
        edit_state(&path, |state| state["targets"][0]["url"] = json!(url));
        let api = api_with(config(), None, &clock);
        let list = targets_of(&call(&api, Method::GET, "/relay/v1/targets", ADMIN, "").await);
        assert_eq!(list.len(), 1, "{url:?}");
        assert_eq!(list[0]["paused"], true, "{url:?}");
        assert!(live_urls(&api).is_empty(), "{url:?}");
        assert_eq!(stored_targets(&path)[0]["url"], url, "kept as it was");
    }
}

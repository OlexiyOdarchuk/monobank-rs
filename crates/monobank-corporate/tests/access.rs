//! Access requests and a client's data against a mock server.

#![cfg(feature = "tokio")]

mod support;

use futures_util::TryStreamExt as _;
use monobank_corporate::{
    AccessDenied, AccessEnd, AccessRequest, AccountId, AuthStatus, ClientId, CompanyUpdate, Error,
    Permission, Permissions, ProlongStatus, RequestId, RetryPolicy, SendId,
};
use serde_json::json;
use support::{
    CLIENT_INFO_EXAMPLE, STATEMENT_EXAMPLE, Signed, assert_call, at, mount, mount_error,
    only_request, request_count, setup, setup_with,
};
use wiremock::{Mock, ResponseTemplate, matchers};

const REQUEST_ID: &str = "uLkwh3NzFAfEkj7urj5C7AU_";

#[tokio::test]
async fn request_access_signs_the_permissions_and_sends_the_headers() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount(
        &server,
        "POST",
        "/personal/auth/request",
        200,
        r#"{"acceptUrl":"https://mbnk.app/auth/uLkwh3NzFAfEkj7urj5C7AU_","tokenRequestId":"uLkwh3NzFAfEkj7urj5C7AU_"}"#,
    )
    .await;

    let access = AccessRequest::new()
        .permissions([
            Permission::Name,
            Permission::PersonalAccounts,
            Permission::Jars,
        ])
        .send_ids([SendId::new("jar/9FbwRMoYJt")])
        .callback("https://example.com/monobank/access")
        .use_deeplink(false);
    let created = client.request_access(&access).await.unwrap();
    assert_eq!(created.request_id, RequestId::new(REQUEST_ID));
    assert_eq!(
        created.accept_url,
        "https://mbnk.app/auth/uLkwh3NzFAfEkj7urj5C7AU_"
    );

    let request = only_request(&server).await;
    let body = assert_call(
        &request,
        "POST",
        "/personal/auth/request",
        None,
        &Signed::Permissions("psj"),
    );
    assert_eq!(body, json!({ "sendIds": ["jar/9FbwRMoYJt"] }));
    assert_eq!(
        request.headers.get("x-callback").unwrap(),
        "https://example.com/monobank/access"
    );
    assert_eq!(request.headers.get("x-use-deeplink").unwrap(), "false");
}

#[tokio::test]
async fn request_access_without_options_sends_no_body() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/personal/auth/request",
        200,
        r#"{"acceptUrl":"https://mbnk.app/auth/x","tokenRequestId":"x"}"#,
    )
    .await;
    client.request_access(&AccessRequest::new()).await.unwrap();
    let request = only_request(&server).await;
    let body = assert_call(
        &request,
        "POST",
        "/personal/auth/request",
        None,
        &Signed::Plain,
    );
    assert!(body.is_null());
    for absent in ["x-permissions", "x-callback", "x-use-deeplink"] {
        assert!(request.headers.get(absent).is_none(), "{absent}");
    }
}

#[tokio::test]
async fn request_access_is_checked_and_not_retried() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount_error(&server, 503, "unavailable").await;
    for bad in [
        AccessRequest::new().permissions([Permission::Jars]),
        AccessRequest::new()
            .permissions(Permissions::from_letters("is"))
            .send_ids([]),
        AccessRequest::new().callback("http://example.com/cb"),
    ] {
        assert!(client.request_access(&bad).await.is_err(), "{bad:?}");
    }
    assert_eq!(request_count(&server).await, 0);
    client
        .request_access(&AccessRequest::new())
        .await
        .unwrap_err();
    assert_eq!(request_count(&server).await, 1);
}

/// An empty permission set is refused before anything is sent, however it was built
/// (maintainer, 2026-12-24, #231); a `Permission` is one letter, so it cannot be empty.
#[tokio::test]
async fn an_empty_permission_set_is_never_sent() {
    let (server, client) = setup().await;
    mount_error(&server, 503, "unavailable").await;
    for empty in [
        Permissions::new(),
        Permissions::from_letters(""),
        Permissions::from([]),
        serde_json::from_str::<Permissions>(r#""""#).unwrap(),
    ] {
        let refused = client
            .request_access(&AccessRequest::new().permissions(empty.clone()))
            .await;
        assert!(
            matches!(refused, Err(Error::InvalidRequest(_))),
            "{empty:?}"
        );
        let refused = client
            .update(&CompanyUpdate::new().permissions(empty.clone()))
            .await;
        assert!(
            matches!(refused, Err(Error::InvalidRequest(_))),
            "{empty:?}"
        );
    }
    assert_eq!(request_count(&server).await, 0);
}

/// A letter this version does not know is sent as it is, as before.
#[tokio::test]
async fn an_unknown_permission_letter_is_sent() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/personal/auth/request",
        200,
        r#"{"acceptUrl":"https://mbnk.app/auth/x","tokenRequestId":"x"}"#,
    )
    .await;
    client
        .request_access(&AccessRequest::new().permissions(Permissions::from_letters("x")))
        .await
        .unwrap();
    assert_call(
        &only_request(&server).await,
        "POST",
        "/personal/auth/request",
        None,
        &Signed::Permissions("x"),
    );
}

#[tokio::test]
async fn access_status_granted_decodes_the_spec_example() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/personal/auth/request",
        200,
        r#"{"prolongStatus":"waitDecision","validUntil":"2027-01-31T10:00:00Z"}"#,
    )
    .await;
    let status = client
        .access_status(&RequestId::new(REQUEST_ID))
        .await
        .unwrap();
    let AuthStatus::Granted(grant) = status else {
        panic!("{status:?}")
    };
    assert_eq!(grant.valid_until, AccessEnd::At(at(1_801_389_600)));
    assert_eq!(grant.prolong_status, Some(ProlongStatus::WaitDecision));
    let body = assert_call(
        &only_request(&server).await,
        "GET",
        "/personal/auth/request",
        None,
        &Signed::RequestId(REQUEST_ID),
    );
    assert!(body.is_null());
}

#[tokio::test]
async fn access_status_empty_object_is_granted() {
    let (server, client) = setup().await;
    mount(&server, "GET", "/personal/auth/request", 200, "{}").await;
    let status = client
        .access_status(&RequestId::new(REQUEST_ID))
        .await
        .unwrap();
    assert!(status.is_granted());
}

#[tokio::test]
async fn access_status_pending_is_only_the_documented_401() {
    for text in ["X-Request-Id unauthorized", "Request is unauthorized yet"] {
        let (server, client) = setup().await;
        mount_error(&server, 401, text).await;
        let status = client
            .access_status(&RequestId::new(REQUEST_ID))
            .await
            .unwrap();
        assert_eq!(status, AuthStatus::Pending, "{text}");
    }
    for (text, denied) in [
        ("X-Request-Id rejected", AccessDenied::Rejected),
        ("X-Request-Id expired", AccessDenied::Expired),
        (
            "X-Request-Id access period expired",
            AccessDenied::AccessPeriodExpired,
        ),
    ] {
        let (server, client) = setup().await;
        mount_error(&server, 401, text).await;
        let error = client
            .access_status(&RequestId::new(REQUEST_ID))
            .await
            .unwrap_err();
        assert_eq!(AccessDenied::of(&error), Some(denied), "{text}");
    }
    let (server, client) = setup().await;
    mount_error(&server, 404, "Request not found").await;
    let error = client
        .access_status(&RequestId::new(REQUEST_ID))
        .await
        .unwrap_err();
    assert_eq!(AccessDenied::of(&error), Some(AccessDenied::NotFound));
}

#[tokio::test]
async fn a_bad_request_id_is_refused_before_sending() {
    let (server, client) = setup().await;
    for bad in ["", " rid", "rid ", "\trid", "r\u{7f}id", "r\u{85}id"] {
        let id = RequestId::new(bad);
        assert!(
            matches!(
                client.access_status(&id).await,
                Err(Error::InvalidRequest(_))
            ),
            "{bad:?}"
        );
        assert!(matches!(
            client.client_info(&id).await,
            Err(Error::InvalidRequest(_))
        ));
        assert!(matches!(
            client.revoke_grant(&id).await,
            Err(Error::InvalidRequest(_))
        ));
    }
    assert_eq!(request_count(&server).await, 0);
}

#[tokio::test]
async fn client_info_decodes_the_spec_example() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/personal/client-info",
        200,
        CLIENT_INFO_EXAMPLE,
    )
    .await;
    let info = client
        .client_info(&RequestId::new(REQUEST_ID))
        .await
        .unwrap();
    assert_eq!(info.client_id, Some(ClientId::new("3MSaMMtczs")));
    assert_eq!(info.is_adult, Some(true));
    assert_eq!(info.permissions, Some(Permissions::from_letters("psf")));
    assert_eq!(info.accounts[0].balance, Some(10_000_000));
    assert_eq!(info.jars.len(), 1);
    assert_eq!(info.managed_clients[0].accounts.len(), 1);
    let debug = format!("{info:?}");
    for hidden in [
        "Мазепа",
        "UA733220010000026201234567890",
        "1234567890\"",
        // The jar's own texts, as the personal `Jar` hides them.
        "тепловізор",
        "перемогти",
    ] {
        assert!(!debug.contains(hidden), "{hidden}: {debug}");
    }
    // Whether the client is an adult is hidden, as personal `ClientInfo` hides it.
    assert!(debug.contains("is_adult: ***"), "{debug}");
    let mut minor = info.clone();
    minor.is_adult = Some(false);
    assert_eq!(format!("{minor:?}"), debug);
    let body = assert_call(
        &only_request(&server).await,
        "GET",
        "/personal/client-info",
        None,
        &Signed::RequestId(REQUEST_ID),
    );
    assert!(body.is_null());
}

#[tokio::test]
async fn statement_sends_the_window_and_decodes_the_spec_example() {
    let (server, client) = setup().await;
    let route = "/personal/statement/kKGVoZuHWzqVoZuH/1554466347/1554476347";
    mount(&server, "GET", route, 200, STATEMENT_EXAMPLE).await;
    let rows = client
        .statement(
            &RequestId::new(REQUEST_ID),
            &AccountId::new("kKGVoZuHWzqVoZuH"),
            at(1_554_466_347),
            Some(at(1_554_476_347)),
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id.as_str(), "ZuHWzqkKGVo=");
    assert_eq!(rows[0].amount, -95_000);
    let body = assert_call(
        &only_request(&server).await,
        "GET",
        route,
        None,
        &Signed::RequestId(REQUEST_ID),
    );
    assert!(body.is_null());
}

#[tokio::test]
async fn statement_to_now_leaves_out_to() {
    let (server, client) = setup().await;
    let from = jiff::Timestamp::now().as_second() - 86_400;
    let route = format!("/personal/statement/0/{from}");
    mount(&server, "GET", &route, 200, "[]").await;
    let id = RequestId::new(REQUEST_ID);
    let account = AccountId::default_account();
    let rows = client
        .statement(&id, &account, at(from), None)
        .await
        .unwrap();
    assert!(rows.is_empty());
    assert_call(
        &only_request(&server).await,
        "GET",
        &route,
        None,
        &Signed::RequestId(REQUEST_ID),
    );
    // "Until now" follows the same window rules as an explicit `to`.
    let old = at(from - 40 * 86_400);
    let future = at(from + 2 * 86_400);
    for from in [old, future] {
        assert!(matches!(
            client.statement(&id, &account, from, None).await,
            Err(Error::InvalidRequest(_))
        ));
    }
    assert_eq!(request_count(&server).await, 1);
}

/// A parameter that needs encoding: the signature covers the path as received.
#[tokio::test]
async fn an_encoded_account_is_signed_as_sent() {
    let (server, client) = setup().await;
    let route = "/personal/statement/a%2Fb%20c=:@/1554466347/1554476347";
    mount(&server, "GET", route, 200, "[]").await;
    client
        .statement(
            &RequestId::new(REQUEST_ID),
            &AccountId::new("a/b c=:@"),
            at(1_554_466_347),
            Some(at(1_554_476_347)),
        )
        .await
        .unwrap();
    assert_call(
        &only_request(&server).await,
        "GET",
        route,
        None,
        &Signed::RequestId(REQUEST_ID),
    );
}

#[tokio::test]
async fn statement_refuses_a_bad_window() {
    let (server, client) = setup().await;
    let id = RequestId::new(REQUEST_ID);
    let account = AccountId::default_account();
    for (from, to) in [(100, 100), (100, 50), (0, 2_682_001)] {
        assert!(matches!(
            client
                .statement(&id, &account, at(from), Some(at(to)))
                .await,
            Err(Error::InvalidRequest(_))
        ));
    }
    assert_eq!(request_count(&server).await, 0);
}

/// A repeated read is signed again, with the time of the repeat (go-audit K5).
#[tokio::test]
async fn a_repeat_is_signed_with_a_new_time() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default().max_attempts(2))).await;
    Mock::given(matchers::method("GET"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "1")
                .set_body_string(r#"{"errorDescription":"Too many requests"}"#),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount(
        &server,
        "GET",
        "/personal/client-info",
        200,
        CLIENT_INFO_EXAMPLE,
    )
    .await;

    client
        .client_info(&RequestId::new(REQUEST_ID))
        .await
        .unwrap();

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    let time = |i: usize| -> i64 {
        requests[i].headers["x-time"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap()
    };
    assert!(time(1) > time(0), "{} then {}", time(0), time(1));
    for request in &requests {
        assert_call(
            request,
            "GET",
            "/personal/client-info",
            None,
            &Signed::RequestId(REQUEST_ID),
        );
    }
}

#[tokio::test]
async fn statement_stream_walks_back_in_windows() {
    let (server, client) = setup().await;
    // 40 days: a 31-day window, then the rest, which holds the spec's row.
    let from = 1_554_466_347;
    let to = from + 40 * 86_400;
    let split = to - 31 * 86_400;
    let newest = format!("/personal/statement/0/{split}/{to}");
    let oldest = format!("/personal/statement/0/{from}/{}", split - 1);
    mount(&server, "GET", &newest, 200, "[]").await;
    mount(&server, "GET", &oldest, 200, STATEMENT_EXAMPLE).await;

    let rows: Vec<_> = client
        .statement_stream(
            &RequestId::new(REQUEST_ID),
            &AccountId::default_account(),
            at(from),
            Some(at(to)),
        )
        .try_collect()
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2);
    for (request, route) in requests.iter().zip([&newest, &oldest]) {
        assert_call(request, "GET", route, None, &Signed::RequestId(REQUEST_ID));
    }
}

#[tokio::test]
async fn statement_limiter_separates_accesses_and_accounts() {
    use monobank_core::{BoxFuture, RateLimitContext, RateLimiter};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Recorder(Mutex<Vec<String>>);
    impl RateLimiter for Recorder {
        fn acquire<'a>(
            &'a self,
            context: RateLimitContext<'a>,
        ) -> BoxFuture<'a, monobank_core::Result<()>> {
            self.0
                .lock()
                .unwrap()
                .push(context.key().unwrap().to_owned());
            Box::pin(async { Ok(()) })
        }
    }

    let recorder = Arc::new(Recorder::default());
    let (server, client) = setup_with(|b| b.rate_limiter(Arc::clone(&recorder))).await;
    Mock::given(matchers::method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    let now = monobank_corporate::Timestamp::now().as_second();
    for (access, account, end) in [
        ("first", "0", Some(at(now))),
        ("second", "0", Some(at(now))),
        ("first", "other", Some(at(now))),
        ("first", "0", None),
        ("first/x", "other", None),
        ("first", "x/other", None),
    ] {
        client
            .statement(
                &RequestId::new(access),
                &AccountId::new(account),
                at(now - 60),
                end,
            )
            .await
            .unwrap();
    }
    let keys = recorder.0.lock().unwrap();
    assert_ne!(keys[0], keys[1]);
    assert_ne!(keys[0], keys[2]);
    assert_eq!(keys[0], keys[3]);
    assert_ne!(keys[4], keys[5]);
    assert!(!keys[0].contains("first"));
}

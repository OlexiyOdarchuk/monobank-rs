//! Consents against a mock server. The answers are built from the examples of the spec
//! (`specs/openbanking.json`, `2026.11.10`).

// The clients here have no certificate, which takes `configure_reqwest_0_13` (see support).
#![cfg(feature = "reqwest-0_13")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use jiff::civil::date;
use monobank_openbanking::consent::{
    AccessRight, AccountAccess, AccountReference, AccountRights, ConsentStatus, ConsentType,
    CreateConsentRequest, Recurrence,
};
use monobank_openbanking::{
    ConsentId, Error, Iban, Psu, RequestId, RetryPolicy, ScaApproach, ScaStatus,
};
use serde_json::json;
use support::{
    assert_call, assert_no_psu, assert_only_headers, header, mount, nothing_sent, only_request,
    requests, setup, setup_with,
};

const CONSENT: &str = "2409105jHHToBoHe3Lqw";
const IBAN: &str = "UA413220010000026206347644036";

fn request() -> CreateConsentRequest {
    CreateConsentRequest::new(
        Psu::new("8.8.8.8".parse().unwrap()).person(Iban::new(IBAN)),
        AccountAccess::new()
            .card(AccountRights::new(
                AccountReference::new(Iban::new(IBAN)).currency("UAH"),
                [AccessRight::Balances, AccessRight::Transactions],
            ))
            .current(AccountRights::new(
                AccountReference::new(Iban::new("UA173220010000026002700000121")),
                [AccessRight::AccountDetails],
            )),
        Recurrence::Recurring,
        date(2024, 12, 31),
        4,
    )
    .redirect_uri("https://example.com/redirect")
}

/// The 201 of the spec: its properties' examples.
const CREATED: &str = r#"{
  "consentId": "2409105jHHToBoHe3Lqw",
  "consentStatus": "received",
  "_links": {
    "startAuthorisation": {
      "href": "https://ob-ext.mono.st4g3.com/ext/v2/consents/account-access/2409105jHHToBoHe3Lqw/authorisations"
    }
  }
}"#;

const LOCATION: &str =
    "https://ob-ext.mono.st4g3.com/ext/v2/consents/account-access/2409105jHHToBoHe3Lqw";

#[tokio::test]
async fn create_consent_sends_the_spec_request() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/v2/consents/account-access",
        201,
        CREATED,
        &[
            ("Location", LOCATION),
            ("X-Request-ID", "99391c7e-ad88-49ec-a2ad-99ddcb1f7721"),
        ],
    )
    .await;
    let created = client.create_consent(&request()).await.unwrap();
    assert_eq!(created.consent_id, ConsentId::new(CONSENT));
    assert_eq!(created.consent_status, Some(ConsentStatus::Received));
    assert!(
        created
            .links
            .start_authorisation
            .as_ref()
            .unwrap()
            .href
            .ends_with("/authorisations")
    );
    assert_eq!(
        created.location.as_ref().map(|l| l.href.as_str()),
        Some(LOCATION)
    );
    // Debug shows only the hosts of the links, not the consent's path.
    let debug = format!("{created:?}");
    assert!(!debug.contains("/v2/consents"), "{debug}");

    let sent = only_request(&server).await;
    let body = assert_call(&sent, "POST", "/v2/consents/account-access", None);
    assert_eq!(
        body,
        json!({
            "access": {
                "cards": [{
                    "account": {"iban": IBAN, "currency": "UAH"},
                    "rights": ["balances", "transactions"]
                }],
                "payments": [{
                    "account": {"iban": "UA173220010000026002700000121"},
                    "rights": ["accountDetails"]
                }]
            },
            "consentType": "detailed",
            "recurringIndicator": true,
            "validTo": "2024-12-31",
            "frequencyPerDay": 4
        })
    );
    assert_eq!(header(&sent, "psu-id"), Some(IBAN));
    assert_eq!(header(&sent, "psu-id-type"), Some("IBAN"));
    assert_eq!(header(&sent, "psu-ip-address"), Some("8.8.8.8"));
    assert_eq!(
        header(&sent, "tpp-redirect-uri"),
        Some("https://example.com/redirect")
    );
    assert_only_headers(
        &sent,
        &[
            "psu-id",
            "psu-id-type",
            "psu-ip-address",
            "tpp-redirect-uri",
        ],
    );
}

#[tokio::test]
async fn create_consent_for_a_legal_entity_one_off() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/v2/consents/account-access",
        201,
        CREATED,
        &[],
    )
    .await;
    let request = CreateConsentRequest::new(
        Psu::new("8.8.8.8".parse().unwrap()).corporate(Iban::new("UA173220010000026002700000121")),
        AccountAccess::new().savings(AccountRights::new(
            AccountReference::new(Iban::new(IBAN)),
            [AccessRight::Balances],
        )),
        Recurrence::OneOff,
        date(2024, 12, 31),
        1,
    );
    let created = client.create_consent(&request).await.unwrap();
    // A missing Location is not an error: the consent exists.
    assert_eq!(created.location, None);
    let sent = only_request(&server).await;
    let body = assert_call(&sent, "POST", "/v2/consents/account-access", None);
    assert_eq!(body["recurringIndicator"], json!(false));
    assert_eq!(body["access"]["savings"][0]["rights"], json!(["balances"]));
    assert_eq!(
        header(&sent, "psu-corporate-id"),
        Some("UA173220010000026002700000121")
    );
    assert_eq!(header(&sent, "psu-corporate-id-type"), Some("IBAN"));
    assert_only_headers(
        &sent,
        &[
            "psu-corporate-id",
            "psu-corporate-id-type",
            "psu-ip-address",
        ],
    );
}

#[tokio::test]
async fn create_consent_errors() {
    // go-monobank-sdk took an empty 201 for a consent with an empty id.
    let (server, client) = setup().await;
    mount(&server, "POST", "/v2/consents/account-access", 201, "", &[]).await;
    assert!(matches!(
        client.create_consent(&request()).await,
        Err(Error::Decode(_))
    ));

    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/v2/consents/account-access",
        400,
        r#"{"apiClientMessages":[{"category":"ERROR","code":"CURRENCY_MISMATCH","text":"Currency mismatch: expected UAH, got USD"}]}"#,
        &[],
    )
    .await;
    let err = client.create_consent(&request()).await.unwrap_err();
    let api = err.api_error().unwrap();
    assert_eq!(api.status(), 400);
    assert_eq!(api.code(), Some(monobank_openbanking::CURRENCY_MISMATCH));
    assert_eq!(
        api.description(),
        Some("Currency mismatch: expected UAH, got USD")
    );

    // Refused before sending.
    let (server, client) = setup().await;
    let psu = || Psu::new("8.8.8.8".parse().unwrap());
    let account = || AccountReference::new(Iban::new(IBAN));
    for bad in [
        CreateConsentRequest::new(
            psu(),
            AccountAccess::new().card(AccountRights::new(account(), [])),
            Recurrence::Recurring,
            date(2024, 12, 31),
            4,
        ),
        CreateConsentRequest::new(
            psu(),
            AccountAccess::new().card(AccountRights::new(account(), [AccessRight::Balances])),
            Recurrence::Recurring,
            date(2024, 12, 31),
            0,
        ),
        CreateConsentRequest::new(
            psu(),
            AccountAccess::new().loan(AccountRights::new(
                AccountReference::new(Iban::new("")),
                [AccessRight::Balances],
            )),
            Recurrence::Recurring,
            date(2024, 12, 31),
            1,
        ),
        request().redirect_uri("https://example.com/\nX-Evil: 1"),
        // `TPP-Redirect-URI` is `format: uri`.
        request().redirect_uri("not a uri"),
        // The URL parser would drop these, but the header would carry them.
        request().redirect_uri("https://example.com/re\tdirect"),
        request().redirect_uri(" https://example.com/redirect "),
        request().redirect_uri("https://example.com/redirect\u{7f}"),
        // The spec's currency: three capital letters.
        CreateConsentRequest::new(
            psu(),
            AccountAccess::new().card(AccountRights::new(
                account().currency("ГРН"),
                [AccessRight::Balances],
            )),
            Recurrence::Recurring,
            date(2024, 12, 31),
            1,
        ),
        CreateConsentRequest::new(
            psu(),
            AccountAccess::new().card(AccountRights::new(
                account().currency("UA"),
                [AccessRight::Balances],
            )),
            Recurrence::Recurring,
            date(2024, 12, 31),
            1,
        ),
    ] {
        assert!(
            matches!(
                client.create_consent(&bad).await,
                Err(Error::InvalidRequest(_))
            ),
            "{bad:?}"
        );
    }
    assert!(nothing_sent(&server).await);
}

/// The constraints of the spec still sent unchecked before #325: each is refused, and
/// nothing is sent.
#[tokio::test]
async fn create_consent_refuses_the_remaining_spec_constraints() {
    let (server, client) = setup().await;
    let psu = || Psu::new("8.8.8.8".parse().unwrap());
    let with_account = |iban: &str, rights: Vec<AccessRight>| {
        CreateConsentRequest::new(
            psu(),
            AccountAccess::new().card(AccountRights::new(
                AccountReference::new(Iban::new(iban)),
                rights,
            )),
            Recurrence::Recurring,
            date(2024, 12, 31),
            1,
        )
    };
    let mut bad = vec![
        // `http`/`https` need `//` and a host in the text sent: the URL parser reads
        // these as `https://done/`, `https://example.com/` and so on.
        request().redirect_uri("https:///done"),
        request().redirect_uri("https:example.com/done"),
        request().redirect_uri("https:/example.com/done"),
        request().redirect_uri("HTTP:example.com"),
        request().redirect_uri("https://:443/done"),
        request().redirect_uri("https://user@/done"),
        request().redirect_uri("https:\\\\example.com/done"),
        // A `%` must start an escape of two hex digits, in any scheme.
        request().redirect_uri("https://example.com/%zz"),
        request().redirect_uri("https://example.com/done%"),
        request().redirect_uri("https://example.com/done%4"),
        request().redirect_uri("myapp:done%g1"),
        request().redirect_uri("https://e.com\\@evil.com/"),
        request().redirect_uri("https://e%2Ecom/"),
        request().redirect_uri("https://пример.укр/done"),
        request().redirect_uri("https://e.com/a|b{c}"),
        request().redirect_uri("https://a@b@c/"),
        // `rights` items are `accessRightsCodes`, a closed enum.
        with_account(IBAN, vec![AccessRight::from("owner")]),
        with_account(
            IBAN,
            vec![AccessRight::Balances, AccessRight::from("payments")],
        ),
        // `IBAN`: `[A-Z]{2,2}[0-9]{2,2}[a-zA-Z0-9]{1,30}`, read as the whole value.
        with_account("ua413220010000026206347644036", vec![AccessRight::Balances]),
        with_account("UA4A3220010000026206347644036", vec![AccessRight::Balances]),
        with_account(
            "UA41 3220 0100 0002 6206 3476 4403 6",
            vec![AccessRight::Balances],
        ),
        with_account("UA41", vec![AccessRight::Balances]),
        with_account(
            &format!("UA41{}", "1".repeat(31)),
            vec![AccessRight::Balances],
        ),
        with_account("UA41322001000002620634764403Ї", vec![AccessRight::Balances]),
    ];
    // `PSU-ID` and `PSU-Corporate-ID` are IBANs too (`PSU-ID-Type: IBAN`).
    for psu in [
        psu().person(Iban::new("UA41-3220")),
        psu().corporate(Iban::new("41UA3220010000026206347644036")),
    ] {
        bad.push(CreateConsentRequest::new(
            psu,
            AccountAccess::new().card(AccountRights::new(
                AccountReference::new(Iban::new(IBAN)),
                [AccessRight::Balances],
            )),
            Recurrence::Recurring,
            date(2024, 12, 31),
            1,
        ));
    }
    for bad in bad {
        assert!(
            matches!(
                client.create_consent(&bad).await,
                Err(Error::InvalidRequest(_))
            ),
            "{bad:?}"
        );
    }
    assert!(nothing_sent(&server).await);
}

/// The edges of the same constraints are sent, the redirect URI as given.
#[tokio::test]
async fn create_consent_sends_the_edges_of_the_spec_constraints() {
    let longest = format!("UA41{}", "a".repeat(30));
    let mut cases: Vec<(CreateConsentRequest, Option<&str>)> = [
        "https://example.com/done?next=%2Fhome%20page#top",
        "HTTPS://Example.com:8443/done",
        "http://user@127.0.0.1:8080/done",
        "https://[2001:db8::1]/done",
        "https://[::1]:8080/x",
        // App redirects (RFC 8252) need no host.
        "myapp:done",
        "com.example.app:/oauth2redirect",
        "myapp://",
    ]
    .into_iter()
    .map(|uri| (request().redirect_uri(uri), Some(uri)))
    .collect();
    cases.push((
        CreateConsentRequest::new(
            Psu::new("8.8.8.8".parse().unwrap()).corporate(Iban::new("GB82WEST12345698765432")),
            AccountAccess::new()
                .card(AccountRights::new(
                    AccountReference::new(Iban::new("UA411")),
                    [AccessRight::Balances],
                ))
                .loan(AccountRights::new(
                    AccountReference::new(Iban::new(&longest)),
                    [AccessRight::AccountDetails],
                )),
            Recurrence::OneOff,
            date(2024, 12, 31),
            1,
        ),
        None,
    ));
    for (request, uri) in cases {
        let (server, client) = setup().await;
        mount(
            &server,
            "POST",
            "/v2/consents/account-access",
            201,
            CREATED,
            &[("Location", LOCATION)],
        )
        .await;
        client.create_consent(&request).await.unwrap();
        let sent = only_request(&server).await;
        assert_eq!(header(&sent, "tpp-redirect-uri"), uri);
    }
}

#[tokio::test]
async fn create_consent_is_never_repeated() {
    // The default policy repeats what is safe; a consent is not.
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount(&server, "POST", "/v2/consents/account-access", 503, "", &[]).await;
    let err = client.create_consent(&request()).await.unwrap_err();
    assert_eq!(err.api_error().unwrap().status(), 503);
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn start_consent_authorisation_reads_the_approach() {
    let (server, client) = setup().await;
    let route = format!("/v2/consents/account-access/{CONSENT}/authorisations");
    mount(
        &server,
        "POST",
        &route,
        201,
        r#"{"authorisationId":"2409105jHHToBoHe3Lqw","scaStatus":"started",
            "_links":{"scaRedirect":{"href":"https://ob.example/sca/123"}}}"#,
        &[("ASPSP-SCA-Approach", "REDIRECT")],
    )
    .await;
    let started = client
        .start_consent_authorisation(&ConsentId::new(CONSENT))
        .await
        .unwrap();
    assert_eq!(started.authorisation_id.as_str(), CONSENT);
    assert_eq!(started.sca_status, ScaStatus::Started);
    assert_eq!(started.sca_approach, Some(ScaApproach::Redirect));
    assert_eq!(
        started.links.sca_redirect.unwrap().href,
        "https://ob.example/sca/123"
    );
    assert_eq!(started.links.sca_status, None);
    let sent = only_request(&server).await;
    assert_eq!(
        assert_call(&sent, "POST", &route, None),
        serde_json::Value::Null
    );
    assert_no_psu(&sent);
}

#[tokio::test]
async fn consent_reads_the_spec_example() {
    let (server, client) = setup().await;
    let route = format!("/v2/consents/account-access/{CONSENT}");
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{
          "access": {"cards": [{"account": {"iban": "UA413220010000026206347644036", "currency": "UAH"},
                                "rights": ["accountDetails", "balances", "transactions", "someNewRight"]}]},
          "consentType": "detailed",
          "recurringIndicator": true,
          "validTo": "2024-12-31",
          "frequencyPerDay": 4,
          "consentStatus": "valid"
        }"#,
        &[],
    )
    .await;
    let consent = client.consent(&ConsentId::new(CONSENT)).await.unwrap();
    assert_eq!(consent.consent_type, ConsentType::Detailed);
    assert_eq!(consent.recurrence, Recurrence::Recurring);
    assert_eq!(consent.valid_to, date(2024, 12, 31));
    assert_eq!(consent.frequency_per_day, 4);
    assert!(consent.consent_status.is_valid());
    let rights = &consent.access.cards[0];
    assert_eq!(rights.account.iban, Some(Iban::new(IBAN)));
    assert_eq!(rights.rights[3], AccessRight::from("someNewRight"));
    let sent = only_request(&server).await;
    assert_call(&sent, "GET", &route, None);
    assert_no_psu(&sent);
}

#[tokio::test]
async fn consent_status_and_its_states() {
    let (server, client) = setup().await;
    let route = format!("/v2/consents/account-access/{CONSENT}/status");
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{"consentStatus":"revokedByPsu"}"#,
        &[],
    )
    .await;
    let status = client
        .consent_status(&ConsentId::new(CONSENT))
        .await
        .unwrap();
    assert_eq!(status, ConsentStatus::RevokedByPsu);
    assert!(status.is_final());
    assert!(!ConsentStatus::Received.is_final());
    assert!(!ConsentStatus::from("paused").is_final());
    let sent = only_request(&server).await;
    assert_call(&sent, "GET", &route, None);
    assert_no_psu(&sent);
}

#[tokio::test]
async fn reads_are_repeated_with_the_same_request_id() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    let route = format!("/v2/consents/account-access/{CONSENT}/status");
    wiremock::Mock::given(wiremock::matchers::path(route.as_str()))
        .respond_with(wiremock::ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{"consentStatus":"valid"}"#,
        &[],
    )
    .await;
    client
        .consent_status(&ConsentId::new(CONSENT))
        .await
        .unwrap();
    let sent = requests(&server).await;
    assert_eq!(sent.len(), 2);
    assert_eq!(
        header(&sent[0], "x-request-id"),
        header(&sent[1], "x-request-id")
    );

    // A new call gets a new id.
    client
        .consent_status(&ConsentId::new(CONSENT))
        .await
        .unwrap();
    let sent = requests(&server).await;
    assert_ne!(
        header(&sent[1], "x-request-id"),
        header(&sent[2], "x-request-id")
    );
}

#[tokio::test]
async fn a_pinned_request_id_is_sent_and_must_be_a_uuid() {
    let (server, client) = setup().await;
    let route = format!("/v2/consents/account-access/{CONSENT}/status");
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{"consentStatus":"valid"}"#,
        &[],
    )
    .await;
    let id = "99391c7e-ad88-49ec-a2ad-99ddcb1f7721";
    client
        .with_request_id(RequestId::new(id))
        .consent_status(&ConsentId::new(CONSENT))
        .await
        .unwrap();
    assert_eq!(
        header(&only_request(&server).await, "x-request-id"),
        Some(id)
    );

    let (server, client) = setup().await;
    let err = client
        .with_request_id(RequestId::new("ticket-42"))
        .consent_status(&ConsentId::new(CONSENT))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)));
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn revoke_consent_takes_204_and_is_not_repeated() {
    let (server, client) = setup().await;
    let route = format!("/v2/consents/account-access/{CONSENT}");
    mount(&server, "DELETE", &route, 204, "", &[]).await;
    client
        .revoke_consent(&ConsentId::new(CONSENT))
        .await
        .unwrap();
    let sent = only_request(&server).await;
    assert_eq!(
        assert_call(&sent, "DELETE", &route, None),
        serde_json::Value::Null
    );
    assert_no_psu(&sent);

    // go-monobank-sdk repeated a DELETE after a 502 and reported the "already revoked"
    // answer of the repeat as the error.
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount(&server, "DELETE", &route, 502, "", &[]).await;
    let err = client
        .revoke_consent(&ConsentId::new(CONSENT))
        .await
        .unwrap_err();
    assert_eq!(err.api_error().unwrap().status(), 502);
    assert_eq!(requests(&server).await.len(), 1);

    let (server, client) = setup().await;
    for dot in ["", ".", ".."] {
        assert!(matches!(
            client.revoke_consent(&ConsentId::new(dot)).await,
            Err(Error::InvalidRequest(_))
        ));
    }
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn a_base_url_keeps_its_ext_prefix() {
    let (server, _) = setup().await;
    let client = monobank_openbanking::Client::builder(monobank_openbanking::Environment::Stage)
        .configure_reqwest_0_13(|http| http)
        .base_url(format!("{}/ext", server.uri()))
        .build()
        .unwrap();
    let route = format!("/ext/v2/consents/account-access/{CONSENT}/status");
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{"consentStatus":"valid"}"#,
        &[],
    )
    .await;
    client
        .consent_status(&ConsentId::new(CONSENT))
        .await
        .unwrap();
    assert_eq!(only_request(&server).await.url.path(), route);
}

/// The spec requires `access` but no list in it, and no `iban` in an account.
#[test]
fn a_consent_without_accounts_or_ibans_is_sent_as_the_spec_allows() {
    let sent = |access: AccountAccess| {
        let call = monobank_openbanking::calls::create_consent(&CreateConsentRequest::new(
            Psu::new("8.8.8.8".parse().unwrap()),
            access,
            Recurrence::Recurring,
            date(2027, 12, 31),
            4,
        ))
        .unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(call.request().body_bytes().unwrap()).unwrap();
        body["access"].clone()
    };
    assert_eq!(sent(AccountAccess::new()), serde_json::json!({}));
    let rights = |account| AccountRights::new(account, [AccessRight::Balances]);
    assert_eq!(
        sent(
            AccountAccess::new()
                .card(rights(AccountReference::without_iban()))
                .current(rights(AccountReference::without_iban().currency("UAH")))
        ),
        serde_json::json!({
            "cards": [{"account": {}, "rights": ["balances"]}],
            "payments": [{"account": {"currency": "UAH"}, "rights": ["balances"]}],
        })
    );
}

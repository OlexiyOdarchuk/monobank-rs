//! The report of a currency that is no code, in every model that can do without one. Its
//! own test binary: the process looks for new fields in an answer once, which
//! `report_logs.rs` waits for.

#![cfg(feature = "autoreport")]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

#[path = "support/reports.rs"]
mod reports;

use monobank_personal::jar::{JarClient, LongJarId, ShortJarId};
use monobank_personal::payment::PaymentId;
use monobank_personal::{Client, Currency, RetryPolicy};
use reports::Reports;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const JAR_ID: &str = "abcdefghijklmnopqrstuvwxyz012345";

/// The currency each of the models reads from `code`, by the field a report names.
async fn read(model: &str, code: &str) -> Option<Currency> {
    let (route, body) = match model {
        "accounts[].currencyCode" => (
            "/personal/client-info".to_owned(),
            format!(r#"{{"clientId":"c","accounts":[{{"id":"a","currencyCode":{code}}}]}}"#),
        ),
        "jars[].currencyCode" => (
            "/personal/client-info".to_owned(),
            format!(r#"{{"clientId":"c","jars":[{{"id":"a","currencyCode":{code}}}]}}"#),
        ),
        "ccy" => (
            "/personal/payment/status".to_owned(),
            format!(r#"{{"paymentId":"1","status":"success","ccy":{code}}}"#),
        ),
        "jar" => (
            format!("/bank/jar/{JAR_ID}"),
            format!(r#"{{"jarId":"j","currency":{code}}}"#),
        ),
        _ => (
            "/api/handler".to_owned(),
            format!(r#"{{"name":"n","jarAmount":1,"extJarId":"j","currency":{code}}}"#),
        ),
    };
    let bank = MockServer::start().await;
    Mock::given(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .mount(&bank)
        .await;
    let client = Client::builder("token")
        .base_url(bank.uri())
        .build()
        .unwrap();
    let jars = JarClient::builder()
        .base_url(bank.uri())
        .send_base_url(bank.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    match model {
        "accounts[].currencyCode" => client.client_info().await.unwrap().accounts[0].currency_code,
        "jars[].currencyCode" => client.client_info().await.unwrap().jars[0].currency_code,
        "ccy" => {
            let id = PaymentId::new("1");
            client.payment_status(&id).await.unwrap().ccy
        }
        "jar" => {
            let id = LongJarId::new(JAR_ID);
            jars.by_long_id(&id).await.unwrap().currency
        }
        _ => {
            let id = ShortJarId::new("short");
            jars.by_short_id(&id).await.unwrap().currency
        }
    }
}

/// It reads as missing; the report names the field and the JSON type. A blank one says as
/// little as none.
#[tokio::test]
async fn a_currency_that_is_no_code_is_reported() {
    for (model, field) in [
        ("accounts[].currencyCode", "accounts[].currencyCode"),
        ("jars[].currencyCode", "jars[].currencyCode"),
        ("ccy", "ccy"),
        ("jar", "currency"),
        ("page", "currency"),
    ] {
        let reports = Reports::default();
        let _guard = tracing::subscriber::set_default(reports.clone());
        let seen = || reports.0.lock().unwrap().clone();
        assert_eq!(read(model, "980").await, Some(Currency::UAH), "{model}");
        for none in [r#""""#, "null"] {
            assert_eq!(read(model, none).await, None, "{model}");
        }
        assert!(seen().is_empty(), "{model} {:?}", seen());

        assert_eq!(read(model, "0").await, None, "{model}");
        let seen = seen();
        assert_eq!(seen.len(), 1, "{model} {seen:?}");
        assert!(seen[0].contains("kind=\"unknown-value\""), "{seen:?}");
        let named = format!("and {field} was a value");
        assert!(seen[0].contains(&named), "{named} {seen:?}");
        assert!(
            seen[0].contains("%22got%22%3A%20%7B%22type%22%3A%22integer%22"),
            "{seen:?}"
        );
    }
}

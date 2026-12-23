//! `endpoints!`: the pure form and the async form of an endpoint give the same result,
//! and `?` in an endpoint's body reaches the caller of either form before anything is
//! sent (issue #162).

use std::sync::atomic::{AtomicUsize, Ordering};

use monobank_core::{
    Answer, ApiRequest, Call, Error, Headers, InvalidRequest, NoAuth, Result, StatusCode,
    Transport, endpoints,
};
use serde::{Deserialize, Serialize};
use wiremock::matchers::{body_json, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A row of the rates.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Rate {
    /// The currency.
    #[serde(rename = "currencyCodeA")]
    pub code: u16,
}

/// An invoice.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Invoice {
    /// Its id.
    #[serde(rename = "invoiceId")]
    pub id: String,
}

#[derive(Serialize)]
struct NewInvoice {
    amount: i64,
}

const RATES: &[u8] = br#"[{"currencyCodeA":840},{"currencyCodeA":978}]"#;
const INVOICE: &[u8] = br#"{"invoiceId":"p2_9ZgpZVsl3"}"#;

fn require(value: &str, what: &'static str) -> Result<()> {
    if value.is_empty() {
        Err(InvalidRequest::new(what).into())
    } else {
        Ok(())
    }
}

/// A front-end that answers every call with one canned answer and counts the calls it
/// was asked to send.
pub struct Canned {
    body: &'static [u8],
    sent: AtomicUsize,
}

impl Canned {
    async fn send<T>(&self, call: Call<T>) -> Result<T> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        let headers = Headers::new();
        call.finish(&Answer::new(StatusCode::OK, &headers, self.body), None)
    }
}

mod canned {
    use super::*;

    endpoints! {
        /// The pure forms.
        pub mod calls;
        impl Canned via send;

        /// Exchange rates. `GET /bank/currency`.
        #[doc(alias = "/bank/currency")]
        pub fn rates(&self) -> Vec<Rate> {
            ApiRequest::get("/bank/currency")
        }

        /// The first rate: a body that returns a `Call` with its own step.
        pub fn first_rate(&self) -> Option<Rate> {
            Call::<Vec<Rate>>::json(ApiRequest::get("/bank/currency"))
                .map(|rates| rates.into_iter().next())
        }

        /// An invoice's status. Refuses an empty id with `?`.
        pub fn invoice(&self, id: &str) -> Invoice {
            require(id, "the invoice id is empty")?;
            ApiRequest::get("/api/merchant/invoice/status").query("invoiceId", id)
        }

        /// The same refusal with `return`.
        pub fn invoice_by_return(&self, id: &str) -> Invoice {
            if id.is_empty() {
                return Err(InvalidRequest::new("the invoice id is empty").into());
            }
            ApiRequest::get("/api/merchant/invoice/status").query("invoiceId", id)
        }
    }
}

fn canned(body: &'static [u8]) -> Canned {
    Canned {
        body,
        sent: AtomicUsize::new(0),
    }
}

fn finish<T>(call: Call<T>, body: &[u8]) -> Result<T> {
    let headers = Headers::new();
    call.finish(&Answer::new(StatusCode::OK, &headers, body), None)
}

#[tokio::test]
async fn both_forms_give_the_same_result() {
    let client = canned(RATES);
    let pure = finish(canned::calls::rates().unwrap(), RATES).unwrap();
    let rates = client.rates().await.unwrap();
    assert_eq!(rates, pure);
    assert_eq!(rates, [Rate { code: 840 }, Rate { code: 978 }]);

    let pure = finish(canned::calls::first_rate().unwrap(), RATES).unwrap();
    assert_eq!(client.first_rate().await.unwrap(), pure);
    assert_eq!(pure, Some(Rate { code: 840 }));

    let client = canned(INVOICE);
    let call = canned::calls::invoice("p2_9ZgpZVsl3").unwrap();
    assert_eq!(
        call.request().path_and_query().unwrap(),
        "/api/merchant/invoice/status?invoiceId=p2_9ZgpZVsl3"
    );
    let pure = finish(call, INVOICE).unwrap();
    assert_eq!(client.invoice("p2_9ZgpZVsl3").await.unwrap(), pure);
}

#[tokio::test]
async fn question_mark_reaches_the_caller_before_sending() {
    let client = canned(INVOICE);
    for result in [
        canned::calls::invoice("").map(|_| ()),
        canned::calls::invoice_by_return("").map(|_| ()),
    ] {
        assert!(
            matches!(result, Err(Error::InvalidRequest(_))),
            "{result:?}"
        );
    }
    let err = client.invoice("").await.unwrap_err();
    assert!(
        matches!(err, Error::InvalidRequest(ref e) if e.message() == "the invoice id is empty")
    );
    let err = client.invoice_by_return("").await.unwrap_err();
    assert!(matches!(err, Error::InvalidRequest(_)));
    assert_eq!(client.sent.load(Ordering::SeqCst), 0, "nothing was sent");
}

/// The async front-end of the SDK, as an API crate's client holds it.
pub struct Live {
    transport: Transport,
}

impl Live {
    async fn send<T>(&self, call: Call<T>) -> Result<T> {
        self.transport.execute_call(call, &NoAuth).await
    }
}

mod live {
    use super::*;

    endpoints! {
        pub(crate) mod calls;
        impl Live via send;

        /// Creates an invoice. `POST /api/merchant/invoice/create/{kind}`.
        pub fn create(&self, kind: &str, amount: i64) -> Invoice {
            require(kind, "the kind is empty")?;
            ApiRequest::post("/api/merchant/invoice/create/{kind}")
                .param("kind", kind)
                .query("v", "2")
                .json(&NewInvoice { amount })?
        }
    }
}

#[tokio::test]
async fn the_transport_sends_what_the_call_says() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/merchant/invoice/create/a%20b"))
        .and(query_param("v", "2"))
        .and(body_json(serde_json::json!({"amount": 4200})))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(INVOICE))
        .expect(1)
        .mount(&server)
        .await;
    let client = Live {
        transport: Transport::builder("https://api.monobank.ua")
            .base_url(server.uri())
            .build()
            .unwrap(),
    };
    let call = live::calls::create("a b", 4200).unwrap();
    assert_eq!(*call.request().method(), monobank_core::Method::POST);
    assert_eq!(
        call.request().path_and_query().unwrap(),
        "/api/merchant/invoice/create/a%20b?v=2"
    );
    let pure = finish(call, INVOICE).unwrap();
    let sent = client.create("a b", 4200).await.unwrap();
    assert_eq!(sent, pure);
    assert!(matches!(
        client.create("", 1).await,
        Err(Error::InvalidRequest(_))
    ));
}

#[tokio::test]
async fn the_transport_turns_an_unexpected_status_into_an_api_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(400)
                .set_body_bytes(&br#"{"errCode":"BAD_REQUEST","errText":"no"}"#[..]),
        )
        .mount(&server)
        .await;
    let client = Live {
        transport: Transport::builder("https://api.monobank.ua")
            .base_url(server.uri())
            .build()
            .unwrap(),
    };
    let err = client.create("x", 1).await.unwrap_err();
    let api = err.api_error().unwrap();
    assert_eq!(api.status(), StatusCode::BAD_REQUEST);
    assert_eq!(api.code(), Some("BAD_REQUEST"));
    assert_eq!(api.path(), "/api/merchant/invoice/create/x");
}

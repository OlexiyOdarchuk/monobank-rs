//! What a report of undocumented behaviour says of the answer to a webhook.
//!
//! Its own test binary: a report is given once in a process, and after a body in which no
//! field is to blame the next such one is looked at a minute later.

#![cfg(all(feature = "axum", feature = "actix-web"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

#[path = "support/webhook_subject.rs"]
mod subject;

use monobank_personal::webhook::Receiver;
use subject::{Personal, bank, key, once, sign};

once::on_each_framework!(Personal<false>: a_report_names_the_answer_the_bank_got);

/// An event that is too old or of another account is answered without the handler, so it
/// is not reported. With `receive` the app answers, and only `confirm` says how: 200.
#[tokio::test]
async fn only_an_event_the_app_took_is_reported() {
    let reports = once::Reports::default();
    let _guard = tracing::subscriber::set_default(reports.clone());
    let (_server, client) = bank().await;
    let receiver = Receiver::builder()
        .key_client(client)
        .accounts(["account-1"])
        .max_event_age(std::time::Duration::from_secs(3600))
        .build()
        .unwrap();
    let now = jiff::Timestamp::now().as_second();
    let event = |account: &str, time: i64| {
        r#"{"type":"StatementItem","data":{"account":"ACCOUNT","statementItem":{"id":"tx","time":TIME,"amount":{"no":1}}}}"#
            .replace("ACCOUNT", account)
        .replace("TIME", &time.to_string())
    };
    for body in [event("account-1", now - 7200), event("account-2", now)] {
        let headers = sign(&key(1), &body);
        let never = |_| async { Err("not for the handler") };
        receiver
            .handle(&headers, body.as_bytes(), never)
            .await
            .unwrap();
        let delivery = receiver.receive(&headers, body.as_bytes()).await.unwrap();
        assert!(delivery.into_new().is_none());
    }
    assert_eq!(reports.after(0).await, [""; 0]);

    // An event it cannot read, a payment in a state it does not know, another type.
    let payment = r#"{"paymentId":"p","status":"newstate","amount":1,"ccy":980}"#;
    let bodies = [
        (event("account-1", now), "answered 200 and passed the event"),
        (payment.to_owned(), "newstate"),
        (r#"{"type":"NewType","data":{}}"#.to_owned(), "NewType"),
    ];
    for (given, (body, says)) in bodies.iter().enumerate() {
        let headers = sign(&key(1), body);
        let receive = async || {
            let delivery = receiver.receive(&headers, body.as_bytes()).await;
            delivery.unwrap().into_new().unwrap()
        };
        receive().await.release().await.unwrap();
        let pending = receive().await;
        assert_eq!(reports.after(given).await.len(), given, "{body}");
        pending.confirm().await;
        let all = reports.after(given + 1).await;
        assert_eq!(all.len(), given + 1, "{all:?}");
        assert!(all[given].contains(says), "{all:?}");
    }
}

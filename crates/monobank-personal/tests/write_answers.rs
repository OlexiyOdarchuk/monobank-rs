//! What every call that changes something tells its caller for each kind of answer, through
//! both clients (`monobank_core::write_answers` has the kinds and the rules).

#![cfg(all(feature = "tokio", feature = "blocking"))]

use std::path::Path;

use monobank_core::write_answers::{Bank, Repeat::Never, Reply, Table, names_what_was_made};
use monobank_personal::payment::{ExternalId, Payee, PaymentId, PaymentRequest};
use monobank_personal::{Client, Currency, Money, Secret, blocking};

#[tokio::test]
async fn every_write_says_whether_it_may_have_been_done() {
    let bank = Bank::default();
    let client = monobank_core::__client_of!(bank, Client::builder("token"));
    let blocking = monobank_core::__client_of!(bank, blocking::Client::builder("token"));
    let payment = PaymentRequest::new(
        ExternalId::new("order-1"),
        Payee::Card {
            card: Secret::new("4441111111111112"),
        },
        Money::new(15_000, Currency::UAH),
        "Оплата",
    );
    let id = PaymentId::new("p-1");
    let mut table = Table::default();
    monobank_core::__every_write_answers!(table, bank, client, blocking;
        create_payment(&payment) => Never, 200, r#"{"paymentId":"p-1"}"#;
        cancel_payment(&id) => Never, 200, r#"{"paymentId":"p-1","status":"canceled"}"#;
        set_webhook("https://example.com/hook") => Never, 200;
        delete_webhook() => Never, 200;
    );
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    table.finish(
        &src,
        &[
            "rates",
            "server_key",
            "client_info",
            "statement",
            "by_long_id",
        ],
        &["payment_status", "by_short_id"],
    );

    // The bank refuses, but sends the id of what it made.
    let made = [Reply::new(200, r#"{"errCode":"X","paymentId":"made-1"}"#)];
    for (_, result, _) in
        monobank_core::__with_both!(bank, &made, client, blocking; create_payment(&payment))
    {
        names_what_was_made(&result, "paymentId");
    }
}

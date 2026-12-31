//! No call takes the bank's refusal sent with a success status for an answer, whatever
//! stands beside its `errCode`: every pure call, which both clients run, is given one.

#![cfg(feature = "tokio")]

use monobank_personal::jar::{LongJarId, ShortJarId};
use monobank_personal::payment::{ExternalId, Payee, PaymentId, PaymentRequest};
use monobank_personal::{AccountId, Currency, Money, Secret, Timestamp, calls};

#[test]
fn every_call_tells_a_refusal_from_an_answer() {
    let at = |second| Timestamp::from_second(second).unwrap();
    let payment = PaymentRequest::new(
        ExternalId::new("order-1"),
        Payee::Card {
            card: Secret::new("4441111111111112"),
        },
        Money::new(15_000, Currency::UAH),
        "Оплата",
    );
    let id = PaymentId::new("p-1");
    monobank_core::__every_call_refuses!(calls;
        rates(),
        server_key(),
        client_info(),
        statement(&AccountId::new("a"), at(5), None, at(10)),
        create_payment(&payment),
        payment_status(&id),
        cancel_payment(&id),
        set_webhook("https://example.com/hook"),
        delete_webhook(),
        by_long_id(&LongJarId::new("long")),
        by_short_id(&ShortJarId::new("short")),
    );
}

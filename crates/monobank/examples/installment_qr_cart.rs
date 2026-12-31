//! Sells at a cash desk by a QR code: puts a cart behind the code, waits for the buyer
//! and can cancel it. The example of the documentation page `guides/installment/qr-cart`.
//!
//! By default it uses the bank's stage, shared by all partners, with its public test
//! store and QR codes:
//!
//! ```sh
//! cargo run -p monobank --features installment --example installment_qr_cart -- \
//!     P42U3Z https://shop.example/installment/callback
//! ```
//!
//! If the code already has a cart (409), take another one of the codes on the page. With
//! `MONO_INSTALLMENT_STORE_ID` and `MONO_INSTALLMENT_SECRET` it works with your real
//! store, where a buyer who scans the code buys for real money, so it also needs
//! `MONO_ALLOW_INSTALLMENT=yes-change-real-orders`.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use monobank::installment::order::Product;
use monobank::installment::qr::QrCartRequest;
use monobank::installment::{
    Client, Currency, Environment, Error, Money, OrderId, OrderState, OrderStateInfo,
    OrderSubState, QrId, StoreOrderId,
};

// region: consent
/// The variable that says real money may change hands, and the one value that does.
const CONSENT_VAR: &str = "MONO_ALLOW_INSTALLMENT";
const CONSENT: &str = "yes-change-real-orders";

/// The real store's id and secret, `None` for the stage. A real store needs the consent,
/// and its secret is not read without it.
fn real_store(var: impl Fn(&str) -> Option<String>) -> Result<Option<(String, String)>, String> {
    let Some(store_id) = var("MONO_INSTALLMENT_STORE_ID") else {
        return Ok(None);
    };
    if var(CONSENT_VAR).as_deref() != Some(CONSENT) {
        return Err(format!(
            "A cart of a real store can be bought for real money. To go on, set \
             {CONSENT_VAR}={CONSENT} and run it again."
        ));
    }
    let secret = var("MONO_INSTALLMENT_SECRET").ok_or("set MONO_INSTALLMENT_SECRET")?;
    Ok(Some((store_id, secret)))
}
// endregion

// region: uuid
/// The cart's `store_order_id` must be a UUID, new for every cart: a random (version 4)
/// one from 16 random bytes.
fn uuid_v4(bytes: [u8; 16]) -> String {
    // The version in the 7th byte's high half, the variant `10` in the 9th byte.
    let number = u128::from_be_bytes(bytes);
    let number = (number & !(0xf << 76)) | (0x4 << 76);
    let number = (number & !(0x3 << 62)) | (0x2 << 62);
    let hex = format!("{number:032x}");
    let mut text = String::with_capacity(36);
    for (at, digit) in hex.chars().enumerate() {
        if matches!(at, 8 | 12 | 16 | 20) {
            text.push('-');
        }
        text.push(digit);
    }
    text
}
// endregion

// region: next
/// What the cash desk does with a cart's state.
#[derive(Debug, PartialEq)]
enum Next {
    HandOver,
    Stop,
    Wait,
}

fn next_step(state: &OrderStateInfo) -> Next {
    match (&state.state, &state.order_sub_state) {
        (OrderState::Success, Some(OrderSubState::Active)) => Next::HandOver,
        // Any other `SUCCESS` (`DONE`, `RETURNED`, a sub-state added later) is not a new
        // sale to hand over.
        (OrderState::Success | OrderState::Fail, _) => Next::Stop,
        _ => Next::Wait,
    }
}
// endregion

#[tokio::main]
async fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [qr, callback] = args.as_slice() else {
        return Err("usage: installment_qr_cart <QR id> <callback URL>".into());
    };

    // region: client
    let client = match real_store(|name| std::env::var(name).ok())? {
        Some((store_id, secret)) => Client::new(store_id, secret),
        // The stage's public test store.
        None => Client::builder("COMFY", "sign_key")
            .environment(Environment::Stage)
            .build()?,
    };
    // endregion

    // region: create
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes)?;
    let qr = QrId::new(qr.as_str());
    let price = Money::parse_major("2499.99", Currency::UAH)?;
    let cart = client
        .create_qr_cart(&QrCartRequest::new(
            qr.clone(),
            StoreOrderId::new(uuid_v4(bytes)),
            [Product::new("TV", 1, price)],
            callback.as_str(),
        ))
        .await?;
    println!("order {}: ask the buyer to scan the code", cart.id);
    // endregion

    // region: wait
    let sold = wait_for_buyer(&client, &cart.id).await;
    // endregion
    if matches!(sold, Ok(true)) {
        println!("Hand over the goods.");
        return Ok(ExitCode::SUCCESS);
    }
    // region: cancel
    // Frees the code for the next cart. If the buyer has scanned it already, the
    // purchase goes on: such a sale you did not hand over needs a return.
    // A failed cancel is only reported, so it does not hide why the wait ended.
    match client.cancel_qr_cart(&qr).await {
        Ok(()) => println!("the cart is cancelled"),
        Err(error) => eprintln!("the cart is not cancelled: {error}"),
    }
    // endregion
    sold?;
    Ok(ExitCode::FAILURE)
}

// region: not_scanned
/// Whether an error of `order_state` only says that the buyer has not scanned the code
/// yet: 404 by the bank's docs; the stage answered 400 "Order [..] not found" on
/// 2026-12-24.
fn not_scanned(status: u16, description: Option<&str>) -> bool {
    status == 404
        || status == 400
            && description
                .is_some_and(|text| text.starts_with("Order [") && text.ends_with("not found"))
}
// endregion

// region: keep_waiting
/// Whether to poll on. A cart lives 15 minutes; a buyer who has scanned it gets 15
/// minutes from then to accept, and no callback if they do not (the bank's docs). One
/// minute more for each, so the bank's own end is seen.
fn keep_waiting(since_start: Duration, since_scan: Option<Duration>) -> bool {
    const LIMIT: Duration = Duration::from_secs(16 * 60);
    since_scan.unwrap_or(since_start) < LIMIT
}
// endregion

// region: poll
/// Polls until the order's state is final, or the buyer's time is over. `true`: the sale
/// is made.
async fn wait_for_buyer(client: &Client, order: &OrderId) -> Result<bool, Error> {
    let started = Instant::now();
    // When the order was first seen: it exists only once the code is scanned.
    let mut scanned = None::<Instant>;
    loop {
        match client.order_state(order).await {
            Ok(state) => {
                scanned.get_or_insert_with(Instant::now);
                match next_step(&state) {
                    Next::HandOver => return Ok(true),
                    Next::Stop => return Ok(false),
                    Next::Wait => {}
                }
            }
            // Expected until the buyer scans the code.
            Err(Error::Api(error)) if not_scanned(error.status().as_u16(), error.description()) => {
            }
            Err(error) => return Err(error),
        }
        if !keep_waiting(started.elapsed(), scanned.map(|at| at.elapsed())) {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}
// endregion

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 9562, 5.4: the version nibble is 4 and the variant's two high bits are `10`.
    #[test]
    fn a_version_4_uuid() {
        assert_eq!(uuid_v4([0; 16]), "00000000-0000-4000-8000-000000000000");
        assert_eq!(uuid_v4([0xff; 16]), "ffffffff-ffff-4fff-bfff-ffffffffffff");
        let counting = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        assert_eq!(uuid_v4(counting), "00010203-0405-4607-8809-0a0b0c0d0e0f");
    }

    fn state(state: &str, sub: &str) -> OrderStateInfo {
        serde_json::from_value(serde_json::json!({
            "order_id": "o", "state": state, "order_sub_state": sub
        }))
        .unwrap()
    }

    #[test]
    fn a_real_store_needs_the_exact_consent_before_the_secret_is_read() {
        for consent in [None, Some("yes"), Some("yes-change-real-orders ")] {
            let result = real_store(|name| match name {
                "MONO_INSTALLMENT_STORE_ID" => Some("store".to_owned()),
                CONSENT_VAR => consent.map(str::to_owned),
                other => panic!("{other} read without consent"),
            });
            assert!(
                result.is_err_and(|text| text.contains(CONSENT)),
                "{consent:?}"
            );
        }
        assert_eq!(real_store(|_| None), Ok(None));
        let agreed = |secret: bool| {
            real_store(move |name| match name {
                CONSENT_VAR => Some(CONSENT.to_owned()),
                "MONO_INSTALLMENT_SECRET" if !secret => None,
                other => Some(other.to_owned()),
            })
        };
        assert_eq!(
            agreed(true),
            Ok(Some((
                "MONO_INSTALLMENT_STORE_ID".to_owned(),
                "MONO_INSTALLMENT_SECRET".to_owned()
            )))
        );
        assert!(agreed(false).is_err());
    }

    #[test]
    fn no_order_yet_is_not_an_error_of_the_cart() {
        assert!(not_scanned(404, None));
        assert!(not_scanned(400, Some("Order [0a] not found")));
        for (status, description) in [
            (400, None),
            (400, Some("Невірний формат")),
            (401, Some("Order [0a] not found")),
            (500, None),
        ] {
            assert!(
                !not_scanned(status, description),
                "{status} {description:?}"
            );
        }
    }

    #[test]
    fn a_scan_gives_the_buyer_15_minutes_more() {
        let minutes = |m: u64| Duration::from_secs(m * 60);
        // Not scanned: the cart's own life.
        assert!(keep_waiting(minutes(0), None));
        assert!(keep_waiting(minutes(15), None));
        assert!(!keep_waiting(minutes(16), None));
        // Scanned at minute 10: counted from the scan, not from the cart.
        assert!(keep_waiting(minutes(20), Some(minutes(10))));
        assert!(keep_waiting(minutes(25), Some(minutes(15))));
        assert!(!keep_waiting(minutes(26), Some(minutes(16))));
    }

    /// The cart confirms itself: goods are handed over on `SUCCESS/ACTIVE` only. `DONE`
    /// and `RETURNED` are later lives of a sale already made.
    #[test]
    fn goods_are_handed_over_on_success_active_only() {
        assert_eq!(next_step(&state("SUCCESS", "ACTIVE")), Next::HandOver);
        assert_eq!(next_step(&state("SUCCESS", "DONE")), Next::Stop);
        assert_eq!(next_step(&state("SUCCESS", "RETURNED")), Next::Stop);
        assert_eq!(
            next_step(&state("FAIL", "CONFIRM_TIME_EXPIRED")),
            Next::Stop
        );
        assert_eq!(
            next_step(&state("IN_PROCESS", "WAITING_FOR_CLIENT")),
            Next::Wait
        );
        assert_eq!(next_step(&state("SOMETHING_NEW", "ACTIVE")), Next::Wait);
    }
}

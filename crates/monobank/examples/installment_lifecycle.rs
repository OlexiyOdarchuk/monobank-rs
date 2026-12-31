//! What happens to a Покупка частинами order after it is created: a buyer check, a
//! cancel, a confirmation, a return, "is it paid off" and the bank's callback. The
//! example of the documentation page `guides/installment/lifecycle`.
//!
//! With no arguments it walks through the bank's sandbox, which moves no money and needs
//! no credentials:
//!
//! ```sh
//! cargo run -p monobank --features installment --example installment_lifecycle
//! ```
//!
//! With your store's id and secret it works on one of your real orders:
//!
//! ```sh
//! export MONO_INSTALLMENT_STORE_ID=... MONO_INSTALLMENT_SECRET=...
//! ... --example installment_lifecycle -- state <order id>
//! ... --example installment_lifecycle -- callback      # needs --features installment,axum
//! # These change a real order and can move real money:
//! export MONO_ALLOW_INSTALLMENT=yes-change-real-orders
//! ... --example installment_lifecycle -- confirm <order id>
//! ... --example installment_lifecycle -- reject <order id>
//! ... --example installment_lifecycle -- return <order id> <hryvnias> <your return id>
//! ```
//!
//! Buyers' phones, names, cards and IBANs are never printed.

use std::time::Duration;

use monobank::installment::order::{
    CreateOrderRequest, OrderInvoice, Product, RefundMethod, ReturnRequest, SalesChannel,
};
use monobank::installment::{
    Client, Currency, Environment, Money, OrderId, Phone, StoreOrderId, StoreReturnId,
};

// region: consent
/// The variable that says real orders may be changed, and the one value that does.
const CONSENT_VAR: &str = "MONO_ALLOW_INSTALLMENT";
const CONSENT: &str = "yes-change-real-orders";

/// What to do with a real order.
#[derive(Debug, PartialEq)]
enum Command {
    State(OrderId),
    Callback,
    Confirm(OrderId),
    Reject(OrderId),
    Return(OrderId, Money, StoreReturnId),
}

impl Command {
    /// Whether it changes the order.
    fn changes(&self) -> bool {
        matches!(self, Self::Confirm(_) | Self::Reject(_) | Self::Return(..))
    }
}

fn parse_command(args: &[&str]) -> Option<Command> {
    Some(match args {
        ["state", order] => Command::State(OrderId::new(*order)),
        ["callback"] => Command::Callback,
        ["confirm", order] => Command::Confirm(OrderId::new(*order)),
        ["reject", order] => Command::Reject(OrderId::new(*order)),
        ["return", order, sum, id] => Command::Return(
            OrderId::new(*order),
            Money::parse_major(sum, Currency::UAH).ok()?,
            StoreReturnId::new(*id),
        ),
        _ => return None,
    })
}

/// The store's id and secret for `command`. A command that changes an order also needs
/// the consent, and without it the credentials are not even read.
fn credentials(
    command: &Command,
    var: impl Fn(&str) -> Option<String>,
) -> Result<(String, String), String> {
    if command.changes() && var(CONSENT_VAR).as_deref() != Some(CONSENT) {
        return Err(format!(
            "This changes a real order and can move real money. To go on, set \
             {CONSENT_VAR}={CONSENT} and run it again."
        ));
    }
    let need = |name: &str| var(name).ok_or_else(|| format!("set {name}"));
    Ok((
        need("MONO_INSTALLMENT_STORE_ID")?,
        need("MONO_INSTALLMENT_SECRET")?,
    ))
}
// endregion

/// The sandbox walk-through: one order is confirmed and returned, another rejected.
async fn sandbox() -> Result<(), Box<dyn std::error::Error>> {
    // The sandbox's public test store.
    let client = Client::builder("test_store_with_confirm", "secret_98765432--123-123")
        .environment(Environment::Sandbox)
        .build()?;
    let price = Money::parse_major("2499.99", Currency::UAH)?;

    // region: validate
    // Before offering installments: is this phone a monobank client at all?
    let phone = Phone::new("+380501234564");
    println!(
        "a monobank client: {}",
        client.validate_client(&phone).await?
    );
    // endregion

    let order = waiting_order(&client, &phone, price, "a").await?;

    // region: confirm
    let confirmed = client.confirm_order(&order).await?;
    println!("confirmed: {}", confirmed.state);
    // endregion

    // region: paid
    // For a `SUCCESS` order: has the buyer paid every part, and can the bank send the
    // money of a return to the card? The sandbox may answer 400 here, so go on.
    match client.check_paid(&order).await {
        Ok(paid) => println!(
            "fully paid: {}, a return can go to the card: {:?}",
            paid.fully_paid, paid.bank_can_return_money_to_card
        ),
        Err(error) => println!("check paid: {error}"),
    }
    // endregion

    // region: return
    // The whole price is a full return: the bank has no "all". The return's id is
    // yours, one per return.
    let request = ReturnRequest::new(
        order.clone(),
        price,
        StoreReturnId::new(format!("return-{}", order)),
        RefundMethod::ToCard,
    );
    // A status other than `OK` is an error, and the return may still have been accepted:
    // read `order_data` before sending it again.
    let result = client.return_order(&request).await?;
    println!("return: {}", result.status);
    // endregion

    // region: data
    // The details and every return made. The card and the IBAN in them are personal
    // data: print neither. The sandbox may answer 400 here too.
    match client.order_data(&order).await {
        Ok(details) => {
            if let Some(total) = details.total_sum {
                println!("total: {total}");
            }
            for reversal in &details.reverse_list {
                println!("returned {}", reversal.sum);
            }
        }
        Err(error) => println!("order data: {error}"),
    }
    // endregion

    // region: reject
    // An order you cannot fill, while it waits for your confirmation.
    let order = waiting_order(&client, &phone, price, "b").await?;
    let rejected = client.reject_order(&order).await?;
    println!(
        "rejected: {} {:?}",
        rejected.state, rejected.order_sub_state
    );
    // endregion
    Ok(())
}

// region: waiting
/// Creates a sandbox order and waits until it asks for the store's confirmation.
async fn waiting_order(
    client: &Client,
    phone: &Phone,
    price: Money,
    suffix: &str,
) -> Result<OrderId, Box<dyn std::error::Error>> {
    let now = jiff::Timestamp::now();
    let today = now
        .to_zoned_datetime(jiff::tz::TimeZone::get("Europe/Kyiv")?)
        .date();
    let store_order = StoreOrderId::new(format!("example-{}-{suffix}", now.as_second()));
    let created = client
        .create_order(&CreateOrderRequest::new(
            store_order.clone(),
            phone.clone(),
            price,
            OrderInvoice::new(store_order.as_str(), today, SalesChannel::Internet),
            [3, 6, 10],
            [Product::new("Телевізор", 1, price)],
        ))
        .await?;
    for _ in 0..10 {
        let state = client.order_state(&created.order_id).await?;
        if state.is_waiting_for_store_confirm() {
            return Ok(created.order_id);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    Err("the order is still not waiting for the store".into())
}
// endregion

// region: callback
/// Serves `result_callback`. The receiver checks the signature and runs the handler once
/// per state. The callback is only a hint, so the handler asks the bank what the state
/// is now; confirming stays a separate, deliberate step.
#[cfg(feature = "axum")]
async fn serve_callbacks(client: Client) -> Result<(), Box<dyn std::error::Error>> {
    use monobank::installment::OrderStateInfo;
    use monobank::installment::webhook::Receiver;

    let bank = client.clone();
    let router = Receiver::new(client).into_router(move |callback: OrderStateInfo| {
        let bank = bank.clone();
        async move {
            let now = bank.order_state(&callback.order_id).await?;
            println!("order {}: {}", now.order_id, now.state);
            if now.is_waiting_for_store_confirm() {
                println!("the buyer accepted: confirm the order, then hand over the goods");
            }
            Ok::<_, monobank::installment::Error>(())
        }
    });
    let app = axum::Router::new().nest("/webhooks/monobank/installment", router);
    let listener = tokio::net::TcpListener::bind("0.0.0.0:8080").await?;
    axum::serve(listener, app).await?;
    Ok(())
}
// endregion

#[cfg(not(feature = "axum"))]
async fn serve_callbacks(_: Client) -> Result<(), Box<dyn std::error::Error>> {
    Err("the callback mode needs `--features installment,axum`".into())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if args.is_empty() {
        return sandbox().await;
    }
    let command = parse_command(&args)
        .ok_or("usage: state|confirm|reject <order id>, return <order id> <sum> <id>, callback")?;
    let (store_id, secret) = credentials(&command, |name| std::env::var(name).ok())?;
    let client = Client::new(store_id, secret);

    // region: real
    let state = match command {
        Command::Callback => return serve_callbacks(client).await,
        Command::State(order) => client.order_state(&order).await?,
        // Confirm only an order that waits for you: the goods may be handed over before
        // or right after. After a lost answer read the state.
        Command::Confirm(order) => client.confirm_order(&order).await?,
        Command::Reject(order) => client.reject_order(&order).await?,
        // Sent once. After an error that says the return may have been accepted, read
        // `order_data` before sending it again: a repeat could return the money twice.
        Command::Return(order, sum, id) => {
            let request = ReturnRequest::new(order, sum, id, RefundMethod::ToCard);
            println!("return: {}", client.return_order(&request).await?.status);
            return Ok(());
        }
    };
    println!("{} {:?}", state.state, state.order_sub_state);
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order() -> OrderId {
        OrderId::new("o-1")
    }

    #[test]
    fn commands_are_read() {
        assert_eq!(
            parse_command(&["state", "o-1"]),
            Some(Command::State(order()))
        );
        assert_eq!(parse_command(&["callback"]), Some(Command::Callback));
        assert_eq!(
            parse_command(&["confirm", "o-1"]),
            Some(Command::Confirm(order()))
        );
        assert_eq!(
            parse_command(&["reject", "o-1"]),
            Some(Command::Reject(order()))
        );
        assert_eq!(
            parse_command(&["return", "o-1", "12.50", "r-1"]),
            Some(Command::Return(
                order(),
                Money::new(1250, Currency::UAH),
                StoreReturnId::new("r-1")
            ))
        );
    }

    #[test]
    fn anything_else_is_not_a_command() {
        for args in [
            &[][..],
            &["state"],
            &["confirm", "o-1", "extra"],
            &["return", "o-1", "12.50"],
            &["return", "o-1", "12.505", "r-1"],
            &["return", "o-1", "twelve", "r-1"],
            &["delete", "o-1"],
        ] {
            assert_eq!(parse_command(args), None, "{args:?}");
        }
    }

    #[test]
    fn a_change_needs_the_exact_consent_before_anything_is_read() {
        let changing = [
            Command::Confirm(order()),
            Command::Reject(order()),
            Command::Return(
                order(),
                Money::new(100, Currency::UAH),
                StoreReturnId::new("r"),
            ),
        ];
        for command in &changing {
            for consent in [None, Some("yes"), Some("yes-change-real-orders ")] {
                let result = credentials(command, |name| match name {
                    CONSENT_VAR => consent.map(str::to_owned),
                    other => panic!("{other} read without consent"),
                });
                assert!(
                    result.is_err_and(|text| text.contains(CONSENT)),
                    "{command:?}"
                );
            }
            let agreed = credentials(command, |name| {
                Some(if name == CONSENT_VAR { CONSENT } else { name }.to_owned())
            });
            assert!(agreed.is_ok(), "{command:?}");
        }
    }

    #[test]
    fn reading_needs_no_consent() {
        for command in [Command::State(order()), Command::Callback] {
            let result = credentials(&command, |name| {
                (name != CONSENT_VAR).then(|| name.to_owned())
            });
            assert_eq!(
                result,
                Ok((
                    "MONO_INSTALLMENT_STORE_ID".to_owned(),
                    "MONO_INSTALLMENT_SECRET".to_owned()
                ))
            );
            assert!(credentials(&command, |_| None).is_err());
        }
    }
}

# Покупка частинами (`monobank::installment`, feature `installment`)

Installment orders for stores: 3 to 25 monthly parts, the store gets the whole price at once.
`Client::new(store_id, secret)` is production; `Client::builder(..).environment(..)` picks
`Environment::Sandbox` or `Environment::Stage`. Every request is signed; the SDK does it.

## Rules

- A callback is a hint, never proof: ask `order_state` or `confirm_order`.
- Hand over goods only on `SUCCESS`. A QR cart confirms itself: `SUCCESS/ACTIVE`.
- `create_order` is safe to send again with the same `store_order_id`. Nothing else that
  changes an order is repeated: read the state (or `order_data`) first.
- Phones, names, tax numbers, cards, IBANs and guarantee letters are personal data.
- The bank's sandbox refuses `create_order` as of 2026-12-24
  (https://github.com/OlexiyOdarchuk/monobank-rs/issues/341).

## Create and confirm

<!-- example: monobank/installment_order#sandbox -->
```rust
// The sandbox's public test store.
let client = Client::builder("test_store_with_confirm", "secret_98765432--123-123")
    .environment(Environment::Sandbox)
    .build()?;
let price = Money::parse_major("2499.99", Currency::UAH)?;
// The invoice's date as the bank counts days: in Kyiv.
let today = jiff::Timestamp::now()
    .to_zoned_datetime(jiff::tz::TimeZone::get("Europe/Kyiv")?)
    .date();
// Your own id of the order, unique per store.
let store_order = StoreOrderId::new(format!("example-{}", jiff::Timestamp::now().as_second()));
let order = CreateOrderRequest::new(
    store_order.clone(),
    Phone::new("+380501234564"),
    price,
    OrderInvoice::new(store_order.as_str(), today, SalesChannel::Internet),
    [3, 6, 10],
    [Product::new("Телевізор", 1, price)],
);
let created = client.create_order(&order).await?;
```

<!-- example: monobank/installment_order#confirm -->
```rust
// A callback would wake you up; here the state is asked a few times. Hand over the
// goods only when the confirmation comes back as SUCCESS.
for _ in 0..10 {
    let state = client.order_state(&created.order_id).await?;
    println!("{}", state.state);
    if state.is_waiting_for_store_confirm() {
        let confirmed = client.confirm_order(&created.order_id).await?;
        println!("confirmed: {}", confirmed.state);
        if confirmed.state.is_success() {
            println!("Hand over the goods.");
        }
        return Ok(());
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
}
println!("The order is still not waiting for the store; try again later.");
```


## Reject, return

<!-- example: monobank/installment_lifecycle#reject -->
```rust
// An order you cannot fill, while it waits for your confirmation.
let order = waiting_order(&client, &phone, price, "b").await?;
let rejected = client.reject_order(&order).await?;
println!(
    "rejected: {} {:?}",
    rejected.state, rejected.order_sub_state
);
```

<!-- example: monobank/installment_lifecycle#return -->
```rust
// The whole price is a full return: the bank has no "all". The return's id is
// yours, one per return.
let request = ReturnRequest::new(
    order.clone(),
    price,
    StoreReturnId::new(format!("return-{}", order)),
    RefundMethod::ToCard,
);
let result = client.return_order(&request).await?;
println!("return: {}", result.status);
```


## The callback (feature `axum`)

<!-- example: monobank/installment_lifecycle#callback -->
```rust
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
```


## A cart behind a QR code

<!-- example: monobank/installment_qr_cart#create -->
```rust
let mut bytes = [0_u8; 16];
getrandom::fill(&mut bytes)?;
let qr = QrId::new(qr.as_str());
let price = Money::parse_major("2499.99", Currency::UAH)?;
let cart = client
    .create_qr_cart(&QrCartRequest::new(
        qr.clone(),
        StoreOrderId::new(uuid_v4(bytes)),
        [Product::new("Телевізор", 1, price)],
        callback.as_str(),
    ))
    .await?;
println!("order {}: ask the buyer to scan the code", cart.id);
```

<!-- example: monobank/installment_qr_cart#poll -->
```rust
/// Polls until the order's state is final or the cart's 15 minutes are over. `true`: the
/// sale is made.
async fn wait_for_buyer(client: &Client, order: &OrderId) -> Result<bool, Error> {
    for _ in 0..190 {
        match client.order_state(order).await {
            Ok(state) => match next_step(&state) {
                Next::HandOver => return Ok(true),
                Next::Stop => return Ok(false),
                Next::Wait => {}
            },
            // Expected until the buyer scans the code.
            Err(Error::Api(error)) if not_scanned(error.status().as_u16(), error.description()) => {
            }
            Err(error) => return Err(error),
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    Ok(false)
}
```


## Guarantee letter and daily report

<!-- example: monobank/installment_guarantee#pdf -->
```rust
let request = GuaranteeLetterRequest::new(order);
let pdf = client.guarantee_letter_pdf(&request).await?;
// Never over an existing file; the letter is personal data, so keep it private.
std::fs::File::create_new("guarantee.pdf")?.write_all(&pdf)?;
println!("guarantee.pdf: {} bytes", pdf.len());
```

<!-- example: monobank/installment_guarantee#report -->
```rust
let rows = client.daily_report(date).await?;
for row in &rows {
    match row.transferred_sum {
        Some(sum) => println!("{}: {sum}", row.order_id),
        None => println!("{}: no amount", row.order_id),
    }
}
let totals = totals(&rows)?;
println!(
    "{} operations, transferred {}, commission {}",
    totals.rows, totals.transferred, totals.commission
);
```

# Покупка частинами (`monobank::installment`, feature `installment`)

Installment orders for stores: 3 to 25 monthly parts, the store gets the whole price at once.
`Client::new(store_id, secret)` is production; `Client::builder(..).environment(..)` picks
`Environment::Sandbox` or `Environment::Stage`. Every request is signed; the SDK does it.

## Rules

- A callback is a hint, never proof: ask `order_state` or `confirm_order`.
- Goods of an ordinary order: the bank's docs hand them over at
  `is_waiting_for_store_confirm()`, then call `confirm_order`. Confirming first and handing over
  when the answer `is_paid()` works too. Never wait for `SUCCESS` without confirming. After a lost
  answer to confirm read `order_state`: paid means confirmed, still waiting means confirm again.
- A QR cart confirms itself: goods after `is_paid()` (`SUCCESS/ACTIVE`).
- `is_paid()` is `SUCCESS` with `ACTIVE` or `DONE`; `state.is_success()` is also true for a
  returned order. Hand over once per order.
- `create_order` is safe to send again with the same `store_order_id`. Nothing else that
  changes an order is repeated: read the state (or `order_data`) first. The same after
  `Error::Decode`, a 3xx, 408, 5xx or an unexpected 2xx (`Error::Api`) of create, confirm, reject,
  return or `create_qr_cart`: the action may have been done (any other 4xx, a 429 too, is a refusal). After the QR cart: cancel it,
  and use a new `store_order_id` for the next one.
- `return_order` succeeds only with the status `OK`. Any other is `Error::Api` with HTTP 200:
  `ApiError::code()` is the bank's status. Read `order_data` before sending the return again.
- `result_callback` must be `https` (plain `http` only to this machine). For development only,
  `.allow_insecure_result_callback(true)` on `CreateOrderRequest` or `QrCartRequest` allows plain `http`.
- `daily_report` fails as a whole if one of its rows cannot be read; `daily_report_rows` gives the
  others, with `Error::Row` in that row's place. The day is then not complete: do not reconcile it.
- `guarantee_letter_pdf` gives the bytes as sent: a PDF or a signed one (CMS SignedData);
  `monobank::installment::guarantee::extract_pdf` gives the PDF of either (does not verify
  the signature).
- Dates of answers are `BankTime`: `.get()` for the value, `.unread()` for a text the SDK
  cannot read.
- Phones, names, tax numbers, cards, IBANs and guarantee letters are personal data.
- `create_order` always sends `"type":"payment_installments"` in the program: the sandbox refused
  an order without it on 2026-12-24. There is nothing to set.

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
// A callback would wake you up; here the state is asked a few times.
for _ in 0..10 {
    let state = client.order_state(&created.order_id).await?;
    println!("{}", state.state);
    if state.is_waiting_for_store_confirm() {
        // The bank's docs have the goods handed over now and the order confirmed after;
        // here it is confirmed first. If the answer is lost, read the state again.
        let confirmed = client.confirm_order(&created.order_id).await?;
        println!("confirmed: {}", confirmed.state);
        if confirmed.is_paid() {
            println!("Hand over the goods.");
        }
        return Ok(());
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
}
println!("The order is still not waiting for the store; try again later.");
```


## Reject, return

Both sandbox steps below start from an order that waits for the store:

<!-- example: monobank/installment_lifecycle#waiting -->
```rust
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
```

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
// A status other than `OK` is an error, and the return may still have been accepted:
// read `order_data` before sending it again.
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
        [Product::new("TV", 1, price)],
        callback.as_str(),
    ))
    .await?;
println!("order {}: ask the buyer to scan the code", cart.id);
```

<!-- example: monobank/installment_qr_cart#poll -->
```rust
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
```


## Guarantee letter and daily report

<!-- example: monobank/installment_guarantee#pdf -->
```rust
let request = GuaranteeLetterRequest::new(order);
let letter = client.guarantee_letter_pdf(&request).await?;
// Never over an existing file; the letter is personal data, so keep it private.
// The original may be a signed envelope: keep it, it holds the signature.
std::fs::File::create_new("guarantee-letter.original")?.write_all(&letter)?;
// The PDF alone, out of either form (the signature is not verified).
let pdf = extract_pdf(&letter)?;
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
    "{} operations ({} without an amount), transferred {}, commission {}",
    totals.rows, totals.incomplete, totals.transferred, totals.commission
);
```

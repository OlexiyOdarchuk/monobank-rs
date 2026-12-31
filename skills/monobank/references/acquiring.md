# Acquiring (`monobank::acquiring`)

Card payments for a shop: invoices and the payment page, webhooks, holds, refunds, saved
cards, subscriptions, QR desks, split payments, receipts, the statement and the monopay
button. Everything is in the module `monobank::acquiring` (feature `acquiring`) of the
crate `monobank`; the shared items (`Error`, `Result`, `Money`, `Currency`, `Secret`) are
also at the root. The site has one guide per task (`/rust/en/guides/acquiring/`); the
examples are `crates/monobank/examples/acquiring_*.rs`.

| Task | Call |
|---|---|
| Take a payment | `create_invoice`, then the webhook (`webhook::Receiver`) |
| Read an invoice; wait for it to end | `invoice_status`; `poll_invoice` |
| Close an unpaid invoice | `remove_invoice` |
| Hold, then capture or release | `PaymentType::Hold`, `finalize_invoice`, `cancel_invoice` |
| Refund | `cancel_invoice` (`CancelRequest::full`, `CancelRequest::partial`); a POS payment: `pos_cancel`, `pos_cancel_status` |
| Save a card, charge it, delete it | `SaveCardData`, `Client::wallet`, `wallet_payment`, `delete_card` |
| Pay with card data your page took (PCI DSS only) | `payment_direct`, `sync_payment` |
| Recurring payments | `create_subscription`, `subscription_status`, `subscription_payments`, `subscriptions` (all pages: `subscription_payments_stream`, `subscriptions_stream`), `cancel_subscription`, `remove_subscription` |
| QR desk | `qr_list`, `qr_details`, `InvoiceRequest::qr_id`, `qr_reset_amount` |
| Split payments | `split_receivers`, `BasketItem::split_receiver` |
| Receipt, fiscal checks | `receipt`, `send_receipt`, `fiscal_checks` |
| Compare with your records | `statement`, then `reconcile::reconcile` |
| The merchant, terminals | `merchant_details`, `pubkey`, `submerchants`, `t2p_terminals`, `t2p_payment_status` |
| monopay button | `monopay_import_key`, `monopay_keys`, `monopay_delete_key`, `MonopaySigningKey::sign_order` |

Dates, codes and other details of an answer are `Option`: `None` means missing or
unreadable, never zero. The id and status of a call that changes something, and the amount
and currency of an invoice or statement row, are always there, or the call fails.

## Tokens and test mode

The shop's token is `MONO_ACQUIRING_TOKEN`; a test token from <https://api.monobank.ua/>
is `MONO_ACQUIRING_TEST_TOKEN`. Build a client for a test token with `Mode::Test`: it
refuses before sending the calls that do not work or do harm on one (the receipt calls,
and the split calls, which switch split mode on for the token for good). Never put a
token in the source.

What moves real money needs the user's explicit consent. The examples ask for an opt-in
variable with an exact value: `MONO_ALLOW_REFUND=yes-refund-real-money` for a refund with
the shop's token, `MONO_ALLOW_SPLIT=yes-switch-split-on-for-good` for the split example.

## Invoice and webhook

Amounts are `Money` in minor units (kopiykas). A `debit` or `hold` invoice of 0 or less is
refused before sending: the bank refuses such amounts. `create_invoice`,
`finalize_invoice`, `cancel_invoice`, `wallet_payment` and the other calls that move money
are sent once, never retried. `Error::Transport`, `Error::Decode`,
`Error::ResponseTooLarge` and an `Error::Api` with a 3xx, 408, 5xx or 200 (an `errCode`
in it) leave the outcome unknown, not failed; a 429 is a refusal, nothing was done. Rules in full:
<https://monobank.ishawyha.dev/rust/en/guides/acquiring/accept-payment/#5-a-new-attempt>
(payments) and <https://monobank.ishawyha.dev/rust/en/guides/acquiring/refunds/> (refunds).

- New payment for an order: only when every earlier invoice is closed: `expired`, or
  `reversed` with successful `cancel_list` entries adding up to the whole amount. `created`
  can still be paid, and `failure` perhaps: `remove_invoice` first (`failure` only if the
  buyer has its page), then read again. Use a new `reference` per attempt, stored before
  sending.
- Lost answer to a payment: look for its `reference` in the statement; `success` is paid, a
  `failure` row counts only if that `reference` was sent once; no row or a failed read
  means do not charge again, look later. For a QR desk read `qr_details` and its invoice
  before the statement.
- Refund: before sending, record every attempt with the shop's id of the refund and a new
  `ext_ref`. A `success` entry in the invoice's `cancel_list` for any attempt means that
  refund is done, never send it again. Send nothing while any attempt for the invoice is
  open: its own answer was no 4xx (408 does not count) and no `failure`, the list does
  not have it as `success` or `failure`, and nobody recorded the bank's word on it. A new `ext_ref` does not make a repeat safe.
- Still unknown: a person checks the web cabinet or asks the bank's support before anything
  is sent again. Only a lost `create_invoice` without `qr_id` may simply be made anew, never
  `wallet_payment`, `payment_direct` or `sync_payment`: they charge at once.
- `finalize_invoice`: read the invoice before trying again. `success` there means captured,
  but `hold` soon after does not mean refused: wait until it changes (a webhook or
  `poll_invoice`), and if it stays, a person checks the web cabinet or asks the bank before
  another capture.
- `Ok` from `cancel_invoice`, `finalize_invoice` and `pos_cancel` is not success: branch on
  `status` (a refused refund is `failure` there). `WRONG_CANCEL_AMOUNT` does not prove an
  earlier refund: read `cancel_list`.
- An error of these calls names what was made, if the answer had its id:
  `DecodeError::id()`, and `ApiError::id()` when the bank wrote an `errCode` beside it.
- `cancel_subscription` with a refund: read `subscription_status`; no field shows the
  refund, so never resend the amount blindly.
- `wallet_payment`, `payment_direct`, `sync_payment` give no invoice id when the answer is
  lost: set `reference`, and `webhook_url` on the first two.
- `pos_cancel`: no call finds a POS refund by RRN; wait for the bank's POS refund webhook.

<!-- example: monobank/acquiring_axum#invoice -->
```rust
let amount = Money::new(100, Currency::UAH);
// For the demo only: a process id repeats. In a shop this is new for every attempt.
let reference = format!("acquiring-axum-{}", std::process::id());
let created = client
    .create_invoice(
        &InvoiceRequest::new(amount)
            .merchant_paym_info(MerchantPaymInfo::new().reference(reference.as_str()))
            // The whole address, secret segment included: the bank POSTs here at each
            // change of the invoice's status.
            .webhook_url(format!("{}{}", config.public_url, config.path))
            .validity(VALIDITY),
    )
    .await?;
// A `created` webhook may beat this line and is set aside: fine, nobody can pay yet.
// Set once: nothing else sets it, so the result is not needed.
expected
    .set(Expected {
        id: created.invoice_id.clone(),
        amount,
        reference,
    })
    .ok();
println!("payment page: {}", created.page_url);
```

`Receiver` checks the `X-Sign` signature with the bank's key, which it fetches and keeps,
answers 200 to a repeated delivery without calling your code again, and 401 to a forged
one. Check that the invoice is yours: the `invoiceId` your own `create_invoice` returned,
then the amount and the currency; a matching `reference` alone is never enough. The signature
shows that the bank sent the event, not that it is about your shop. Keep the state with the later `modified_date`.

<!-- example: monobank/acquiring_axum#webhook -->
```rust
/// The path of the webhook: a secret segment from config, so that only the bank knows the
/// full address. At least 32 characters of `A-Z a-z 0-9 - _`.
fn path(secret: &str) -> Option<String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if secret.len() < 32 || !secret.chars().all(allowed) {
        return None;
    }
    Some(format!("/webhooks/monobank/acquiring/{secret}"))
}

/// The invoice this program made, to check each webhook against. The signature says that
/// the bank sent a webhook, not that it is about an invoice of this program.
struct Expected {
    id: InvoiceId,
    amount: Money,
    reference: String,
}

impl Expected {
    fn matches(&self, invoice: &Invoice) -> bool {
        invoice.invoice_id == self.id
            && invoice.amount == self.amount.minor()
            && invoice.ccy == self.amount.currency()
            && invoice.reference.as_deref() == Some(self.reference.as_str())
    }
}

/// The bank's webhook at `path`. The receiver checks the signature of every delivery
/// (a forged or unsigned one is answered 401 and never reaches the closure) and runs the
/// closure once per state of an invoice: the bank may deliver the same state again, and
/// the receiver answers that with 200 without calling it.
///
/// `done` is told when the invoice has a final status. A real shop would also keep the
/// state with the later `modified_date`, since webhooks can arrive out of order.
fn router(
    path: &str,
    client: Client,
    expected: Arc<OnceLock<Expected>>,
    done: Arc<Notify>,
) -> axum::Router {
    let webhook = Receiver::new(client).into_router(move |event: WebhookEvent| {
        let expected = Arc::clone(&expected);
        let done = Arc::clone(&done);
        async move {
            let invoice = match event {
                WebhookEvent::Invoice(invoice) => invoice,
                // Signed by the bank, and this SDK could not read it: never a payment. A
                // real shop stores `event.body()` and asks for the invoice's status.
                WebhookEvent::Unparsed(event) => {
                    println!("a webhook the SDK could not read: {}", event.reason());
                    return Ok(());
                }
                _ => return Ok(()),
            };
            if expected
                .get()
                .is_some_and(|expected| expected.matches(&invoice))
            {
                println!("invoice {}: {}", invoice.invoice_id, invoice.status);
                if invoice.status.is_terminal() {
                    done.notify_one();
                }
            } else {
                // Signed by the bank, but not ours: set it aside, and still answer 200,
                // so that the bank does not send it again.
                println!("a webhook for an invoice this program did not make: ignored");
            }
            Ok::<_, Infallible>(())
        }
    });
    // Without a trailing slash.
    axum::Router::new().nest(path, webhook)
}
```

## Waiting without a webhook

The bank sends an `expired` webhook only for a hold not finalized in time and for an
invoice made with `saveCardData`; for the other invoices only a status read shows they
expired. `poll_invoice` reads until the invoice ends or the timeout passes, and keeps
reading after 408, 429, 5xx (not 501, 505) and transport errors that may pass (a refused certificate ends
it at once). `PollOutcome::TimedOut` has the `last` state and the last `error`;
`PollError` has the `error` that ended the poll and the `last` state, and `?` turns it into
`Error`.

<!-- example: monobank/acquiring_poll#poll -->
```rust
// Longer than the invoice can be paid: an unpaid invoice ends as `expired` here,
// with no webhook needed.
let options =
    PollOptions::new(VALIDITY + Duration::from_secs(2 * 60)).interval(Duration::from_secs(5));
let outcome = client.poll_invoice(&invoice, options).await?;
```

## Holds and refunds

A hold is UAH only and lasts 9 days. Before finalizing, `cancel_invoice` releases it;
after, it is a refund. A full refund on the day of payment (Kyiv time) is a reverse,
anything else a refund.

<!-- example: monobank/acquiring_hold#capture -->
```rust
match settle(invoice.amount, &ORDER, &missing)? {
    Settle::Capture(amount) => {
        let request = FinalizeRequest::new(invoice.invoice_id.clone(), amount);
        let answer = client.finalize_invoice(&request).await?;
        if answer.status != FinalizeStatus::Success {
            return Err(format!("the capture is not known: {}", answer.status).into());
        }
        println!("capturing {}", Money::new(amount, Currency::UAH));
    }
    Settle::Release => {
        // Before the capture, a cancel releases the blocked money (a reversal).
        let request = CancelRequest::full(invoice.invoice_id.clone());
        let answer = client.cancel_invoice(&request).await?;
        // A refusal is an answer too, not an error.
        if answer.status == CancelStatus::Failure {
            return Err("the bank refused to release the hold".into());
        }
        println!("releasing the hold: {}", answer.status);
    }
}
```

<!-- example: monobank/acquiring_refund#refund -->
```rust
let invoice = client.invoice_status(&id).await?;
// `refund` is your id of this refund (such as `order-7-refund-1`). Your shop reads
// `sent`, every attempt for this invoice, from its records. This program keeps none, so
// do not rerun it after a lost answer.
let sent: &[Sent<'_>] = &[];
let earlier = sent.iter().filter(|attempt| attempt.refund == refund);
let ext_ref = format!("{refund}-{}", earlier.count() + 1);
let request = plan(&invoice, asked, refund, &ext_ref, sent)?;
// Your shop records the attempt here, before sending, and its outcome after.
println!("asking for refund {refund}, attempt {ext_ref}");
let answer = client.cancel_invoice(&request).await;
let outcome = outcome_of(&answer);
println!("{ext_ref}: {outcome:?}");
let accepted = answer?;
if outcome == Outcome::Failed {
    return Err("the bank refused the refund".into());
}
println!("{ext_ref}: {}", accepted.status);
```

## Saved cards and subscriptions

The `walletId` you send is a proposal: once `wallet_data` is `created`, keep the id the
bank returns there (it reuses the first wallet of a card it already knows). `card_token`
charges the card; treat it as a secret.

<!-- example: monobank/acquiring_wallet#charge -->
```rust
let cards = client.wallet(wallet).await?;
let card = cards.first().ok_or("the wallet has no cards")?;
// `reference` is new for every attempt and saved with the order before sending: after
// a lost answer there is no invoice id, only this.
let request = WalletPaymentRequest::new(
    WalletPaymentSource::Card(card.card_token.clone()),
    Money::new(amount, Currency::UAH),
    // The shop charges without the buyer at hand, as for a regular payment.
    InitiationKind::Merchant,
)
.merchant_paym_info(MerchantPaymInfo::new().reference(reference))
// Your webhook receiver (its path has a secret segment): after a lost answer the
// webhook still says how the payment ended.
.webhook_url("https://shop.example/webhooks/monobank/acquiring/your-secret-segment");
println!("charging {reference}");
// Sent once: a repeat could charge twice. After a lost answer (no answer, 408,
// 5xx or an error in a 200) wait for the webhook and look for `reference` in the
// statement (`find_order`).
let result = client.wallet_payment(&request).await?;
match charge_result(&result) {
    Charge::Confirm(url) => {
        println!("invoice {}: send the buyer to {url}", result.invoice_id);
    }
    other => println!("invoice {}: {other:?}", result.invoice_id),
}
```

A subscription charges on its interval by itself. `classify_charge` reads a charge with
its card's state and `summary.total_paid`; if that is `None`, look for a paid charge. Only a successful charge
starts access. A failed renewal can qualify for a grace period.

- Check the subscription's status first: `classify_charge` does not see a cancelled one.
  `classify_subscription` reads the subscription itself, `Cancelled` included; without a
  known payment it never grants access.
- Read every charge with `subscription_payments_stream` (no documented order) and compare
  the dates. Charges do not show refunds. A charge that cannot be read is an `Error::Row` item
  and the stream goes on: do not decide access from the rest (`try_next()?` stops there).
- `summary.total_paid` counts all paid charges ever, not whether this interval is paid.
- A card that could not be saved: cancel the subscription before making a new one.

<!-- example: monobank/acquiring_subscription#create -->
```rust
let request = SubscriptionRequest::new(Money::new(amount, Currency::UAH), Interval::months(1))
    .redirect_url("https://shop.example/account/subscription");
// Sent once: a repeat after a lost answer would make a second subscription.
let created = client.create_subscription(&request).await?;
println!(
    "subscription {}: pay the first charge at {}",
    created.subscription_id, created.page_url
);
```

## Reconciliation

`reconcile` is a pure function over a statement and your records
(`LocalPayment::new(amount, status)`; `success` for an order treated as paid); its
report has `only_remote`, `only_local` and `mismatches` (`Amount`, `Status`, `Refunded`,
`Extra`). Several rows of one invoice: a paid one explains failed ones and older holds;
`Extra` is a second payment. A `Refunded` with equal sums is a refund on an explained row:
a person looks at it.

<!-- example: monobank/acquiring_reconcile#statement -->
```rust
let to = Timestamp::now();
let from = to - days;
let statement = client
    .statement(&StatementQuery::since(from).to(to))
    .await?;
let report = reconcile(&statement, &local);
```

## monopay button

The server signs each order with the merchant's own P-256 key; the page passes `keyId`,
`signature`, `requestId` and `payloadBase64` to the widget. The private key never leaves
the server. The button is in beta at the bank.

<!-- example: monobank/acquiring_monopay#sign -->
```rust
// Read once when the server starts; `Debug` shows nothing of it.
let signing_key = MonopaySigningKey::from_pem_file(pem)?;
let mut bytes = [0_u8; 16];
getrandom::fill(&mut bytes)?;
let id = request_id(bytes);
// Your reference, new for every attempt; here made from the request id.
let order = id.split('-').next().unwrap_or_default();
let payload = order_payload(amount, &format!("order-{order}"))?;
let signed = signing_key.sign_order(id.as_str(), &payload)?;
println!("{}", init_config(&signed, key));
```

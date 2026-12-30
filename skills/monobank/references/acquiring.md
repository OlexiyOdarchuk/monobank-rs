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
| Recurring payments | `create_subscription`, `subscription_status`, `subscription_payments`, `subscriptions`, `cancel_subscription`, `remove_subscription` |
| QR desk | `qr_list`, `qr_details`, `InvoiceRequest::qr_id`, `qr_reset_amount` |
| Split payments | `split_receivers`, `BasketItem::split_receiver` |
| Receipt, fiscal checks | `receipt`, `send_receipt`, `fiscal_checks` |
| Compare with your records | `statement`, then `reconcile::reconcile` |
| The merchant, terminals | `merchant_details`, `pubkey`, `submerchants`, `t2p_terminals`, `t2p_payment_status` |
| monopay button | `monopay_import_key`, `monopay_keys`, `monopay_delete_key`, `MonopaySigningKey::sign_order` |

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
`Error::ResponseTooLarge` and an `Error::Api` with 408, 429 or 5xx all leave the outcome open: the money may
have moved. Then:

- `finalize_invoice`, `cancel_invoice`: read the invoice before trying again. Give each
  refund your own `ext_ref` and refuse one already in `cancel_list`. Send a new
  refund only when the invoice's `cancel_list` lists that attempt as failed, or the bank
  answered that very attempt with a 4xx other than 408 and 429 (a refusal of a repeat says
  nothing about an earlier lost one). Mark the id as sent in the shop's records before
  sending. Do not send again if it is marked as sent, is not in `cancel_list`, and that
  attempt got no definite 4xx answer (408 and 429 do not count as one). One that is
  never listed stays unknown: a person checks the web cabinet or asks the bank's support before a new
  one is sent. The statement's `cancel_list` has no id and no
  status.
- `cancel_subscription` with a refund: read `subscription_status`; no field shows the
  refund, so never resend the amount blindly.
- `create_invoice`: a lost unpaid invoice is harmless (nobody got its page URL); create a
  new one. An unpaid invoice is not documented to appear in the statement. Exception:
  with `qr_id` the amount may be payable on a printed code, so look for your reference
  before resetting the desk or charging again. Read the desk first (`qr_details` and its
  invoice), then the statement, or a payment between the reads is missed. A `success`,
  `hold` or `processing` row with your reference is your invoice; a `failure` row does not
  count; without a row it is the one on the desk, if it has your reference. In neither:
  look again a little later before charging anew (the bank documents no delay). If a read
  failed and the other did not find it, do not charge again.
- `reference`: the docs leave its value to the merchant, so a new one for every attempt,
  stored before sending, tells the attempts apart. Keep the link from an order to all its
  attempts and check every earlier one before a new attempt, otherwise two payments for one
  order go unnoticed.
- `wallet_payment`, `payment_direct`, `sync_payment`: there is no invoice id. Give the
  request your own reference (`MerchantPaymInfo::reference`, or
  `SyncPaymentRequest::reference`). In the statement only a row with it whose status is
  `success` proves the payment (read its `cancel_list` for refunds before shipping):
  `hold` means blocked money, `processing` wait, `failure` that attempt failed, and a
  missing row proves nothing (no documented delay; 3-D Secure may be pending). Set `webhook_url` on the first two and wait for the webhook;
  `sync_payment` takes none. Look again, never repeat automatically.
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
one. Check that the invoice is yours (id, amount, currency, reference): the signature
says who sent it, not what it is about. Keep the state with the later `modified_date`.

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
    let webhook = Receiver::new(client).into_router(move |invoice: Invoice| {
        let expected = Arc::clone(&expected);
        let done = Arc::clone(&done);
        async move {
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
reading after 429, 5xx and transport errors.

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
        client
            .finalize_invoice(&FinalizeRequest::new(invoice.invoice_id.clone(), amount))
            .await?;
        println!("capturing {}", Money::new(amount, Currency::UAH));
    }
    Settle::Release => {
        // Before the capture, a cancel releases the blocked money (a reversal).
        client
            .cancel_invoice(&CancelRequest::full(invoice.invoice_id.clone()))
            .await?;
        println!("releasing the hold");
    }
}
```

<!-- example: monobank/acquiring_refund#refund -->
```rust
let invoice = client.invoice_status(&id).await?;
// `ext_ref` is your id of this refund, from your records (such as `order-7-refund-1`):
// once the invoice lists it, a rerun with the same id stops here.
let request = plan(&invoice, asked, ext_ref)?;
println!("asking for refund {ext_ref}");
// Sent once. After an error that leaves the outcome open (`Error::Transport`,
// `Error::Decode`, `Error::ResponseTooLarge` or a 5xx `Error::Api`), the refund may
// have been made and not be listed yet, so do not rerun at once: a partial refund
// could be paid twice. Wait for the webhook, or read the invoice again later.
let accepted = match client.cancel_invoice(&request).await {
    Ok(accepted) => accepted,
    Err(error) => {
        let answer = match &error {
            monobank::Error::Api(api) => Some(api.status().as_u16()),
            _ => None,
        };
        println!(
            "refund {ext_ref}: {}",
            match attempt(None, answer) {
                Attempt::NotMade => "refused; if it was sent only this once, it was not made",
                _ => "not known if it was made: do not send it again, read the invoice later",
            }
        );
        return Err(error.into());
    }
};
println!("refund {ext_ref}: {}", accepted.status);
```

## Saved cards and subscriptions

The `walletId` you send is a proposal: once `wallet_data` is `created`, keep the id the
bank returns there (it reuses the first wallet of a card it already knows). `card_token`
charges the card; treat it as a secret.

<!-- example: monobank/acquiring_wallet#charge -->
```rust
let cards = client.wallet(wallet).await?;
let card = cards.first().ok_or("the wallet has no cards")?;
// `reference` is your order number, saved with the order before sending: after a
// lost answer there is no invoice id, only this.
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
println!("charging order {reference}");
// Sent once, never repeated by the program: a repeat could charge twice. After an
// error that leaves the outcome open (`Error::Transport`, `Error::Decode`,
// `Error::ResponseTooLarge`, a 5xx `Error::Api`), wait for the webhook and look for
// `reference` in the statement (`find_order`): only a `success` row proves that
// the money was taken (its `cancel_list`, whether it went back), and a missing row
// proves nothing.
let result = client.wallet_payment(&request).await?;
match charge_result(&result) {
    Charge::Confirm(url) => {
        println!("invoice {}: send the buyer to {url}", result.invoice_id);
    }
    other => println!("invoice {}: {other:?}", result.invoice_id),
}
```

A subscription charges on its interval by itself. `classify_charge` reads a charge with
its card's state and `summary.total_paid` (zero if absent). Only a successful charge
starts access. A failed renewal can qualify for a grace period.

- Check the subscription's status first: `classify_charge` does not see a cancelled one.
- Read every page of `subscription_payments` (20 a page by default, no documented order) and
  compare the dates. Charges do not show refunds.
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

`reconcile` is a pure function over a statement and your records (`LocalPayment`); its
report has `only_remote`, `only_local` and `mismatches`.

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
// Your order number; here made from the request id.
let order = id.split('-').next().unwrap_or_default();
let payload = order_payload(amount, &format!("order-{order}"))?;
let signed = signing_key.sign_order(id.as_str(), &payload)?;
println!("{}", init_config(&signed, key));
```

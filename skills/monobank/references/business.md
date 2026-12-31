# corp-api for companies (`monobank::business`)

Everything here is in the module `monobank::business` (feature `business`) of the one crate
`monobank`. One `Client` per company, made with `Client::new(token)`; the company's token comes
from the business cabinet, <https://web.monobank.ua/?modal=tokens>, and is neither a personal nor
an acquiring token. Read it from the environment (`MONO_BUSINESS_TOKEN`). Examples are in
`crates/monobank/examples/` (`business_statement`, `business_payment`, `business_salary`,
`business_payslips`, `business_webhook`).

| Task | Call | Wire |
|---|---|---|
| Accounts | `accounts()`, `account(&iban)` | `GET /ext/v1/accounts`, `GET /ext/v1/accounts/{IBAN}` |
| Balance at the end of each day | `account_balances(&iban, from, to)` | `GET /ext/v1/accounts/{iban}/balances` |
| Statement of any period | `statement_stream(&iban, from, to)` | `GET /ext/v1/statement/{account}/{from}/{to}` |
| One statement row | `statement_payment(&lookup)` | `GET /ext/v1/statement?id=` or `?externalReference=` |
| Prepare a payment (a draft to sign) | `prepare_payment(&payment, &key)` | `POST /ext/v1/payment/prepare` |
| A payment's state | `payment_state(&id)`, `payment_state_by_reference(&reference)` | `GET /ext/v1/payment/{id}/state`, `GET /ext/v1/payment/state` |
| Salary contacts | `salary_contacts_stream()` (blocking: `salary_contacts_iter()`), `search_salary_contacts(query, page)`, `salary_contact(&id)`, `create_salary_contact(&contact)`, `delete_salary_contact(&id)`, `delete_salary_contacts(&ids)` | `/ext/v1/salary-contacts…` |
| Registry types | `salary_registry_types()` | `GET /ext/v1/payments/salary/registries/types` |
| A registry in one call | `create_salary_registry(&registry, &key)`, then `salary_registry_status(&id)` | `POST /ext/v1/payments/salary/registries` |
| A registry in batches of up to 1000 | `submit_salary_registry_batch(&batch, &key)` per batch, then `finalize_salary_registry(&reference)` | `POST /ext/v2/payments/salary/registries`, `…/finalize` |
| Did a person get paid | `search_salary_registry_recipients(&search)` | `POST /ext/v2/payments/salary/registries/recipients/search` |
| Payslips | `upload_payslips(&batch)`, `payslip_import_status(period)`, `send_payslips(period)`, `payslip_pdf(&identification, period)`, `delete_payslips(period, &ids)`, `delete_payslip_import(period)` | `/ext/v1/payslips…`, `/ext/v1/payslip-imports…` |
| Payment webhook | `save_webhook(&settings)`, with `WebhookSettings::new(login)` and every setter: `.token_secret(..)`, `.signing_secret(..)`, `.token_url(..)`, `.hook_url(..)`; receive with `webhook::Receiver` | `POST /ext/v1/webhooks` |

## Rules that bite

- Nothing moves money without a signature: `prepare_payment` and the registries make drafts that
  someone with the right signs in the business cabinet or the app.
- Payments and salary amounts are `Money` in `Currency::UAH`, 0.01 to 100 000 000.00; anything
  else is `Error::InvalidRequest` before sending. Balances are `DecimalAmount` (the bank's exact
  decimal text); `balance_money()` and `balance_in(currency)` give `Money`.
- `prepare_payment`, `create_salary_registry` and `submit_salary_registry_batch` take an
  `IdempotencyKey`: one per payment or batch, stored before sending. The SDK repeats them with
  the key; if `error.may_have_been_done()` for the error that remains, call again with the same key, never a new one (a new key
  is a second payment). The registry calls need a UUID key: `IdempotencyKey::new()`. A payment
  takes any key of 3 to 256 characters, without whitespace at its ends or control characters.
  Two different batches never share a key: the second would be a repeat of the first, and its
  people would be lost.
- Refused before sending: an account that is not an IBAN, an `Inn` that is not 10 digits (a
  person without one: `Document`), a control character in a text, `PaymentReceiver::new(iban, code, name)` with the code and the
  name swapped.
- The four deletes are repeated after a lost connection, 429 and a temporary 5xx. For one
  contact or an import a 404 on a repeat is success; for a list of contacts or payslips it
  stays an error that says the outcome is unknown: read before retrying. A 429 is not an
  earlier attempt; another 4xx on a repeat says the earlier one may have worked.
- Every other call that changes something is sent once and never repeated: read before retrying.
- Per bank support (2026-12-24): corp-api limits are 5000 read requests and 100 write requests per hour per company, and `search_salary_registry_recipients` is read-only (retried as safe).
- A transfer between two accounts of the same company arrives as two webhook events (per bank support, 2026-12-24).
- A person is a `PersonId`: `Inn` or a `Document`. Batches and the recipient search take exactly
  one; a new contact and a one-call registry may have both or neither (`without_person`, then
  `inn`, `document`). A new contact also needs `.last_name(..)` and `.first_name(..)`, a payslip
  line (`PayslipAttribute::new(name, sort_order)`) its `.value(..)`.
- Give a payment an `ExternalReference`: when the answer to `prepare_payment` is lost,
  `payment_state_by_reference` finds it.
- `Debug` hides IBANs (country and last 4), names (first letter), tax numbers, documents,
  purposes and amounts of people; `ApiError::path` holds the path with its values, so do not
  log it.

## Pick the account and prepare a payment

<!-- example: monobank/business_payment#sender -->
```rust
/// The first account in the amount's currency whose balance covers the amount. An
/// account whose balance does not read as money of its currency is skipped.
fn pick_sender(accounts: &[Account], amount: Money) -> Option<&Account> {
    accounts.iter().find(|account| {
        account.currency == Some(amount.currency())
            && account
                .balance_money()
                .is_ok_and(|balance| balance.minor() >= amount.minor())
    })
}
```

<!-- example: monobank/business_payment#prepare -->
```rust
let amount = Money::new(1_00, Currency::UAH);
let accounts = client.accounts().await?;
let sender = pick_sender(&accounts, amount).ok_or("no hryvnia account has 1 UAH")?;
let receiver = PaymentReceiver::new(
    Iban::new(std::env::var("MONO_RECEIVER_IBAN")?),
    std::env::var("MONO_RECEIVER_EDRPOU")?,
    std::env::var("MONO_RECEIVER_NAME")?,
);
// Your own id of the payment, which finds it again if the answer is lost, and one
// key per payment: a new key would be a second payment. A repeat brings both back.
let (reference, key) = match again {
    Some(pair) => pair,
    None => (
        ExternalReference::new(format!("example-{}", Timestamp::now().as_second())),
        IdempotencyKey::new()?,
    ),
};
// Keep both before sending (a program stores them with its order): after an
// error, send again with the same key, or `find` the payment by its reference.
println!("reference {reference}, idempotency key {key}");
let payment = PaymentRequest::new(sender.iban.clone(), receiver, PURPOSE, amount)
    .external_reference(reference.clone());
let prepared = client.prepare_payment(&payment, &key).await?;
println!("prepared {}", prepared.id);
```

`PaymentState` is `Draft` (waits for a signature), `Declined` (will not be carried out) or
`InStatement` (being carried out: read the row with `statement_payment`).

<!-- example: monobank/business_payment#find -->
```rust
async fn find(client: &Client, reference: &ExternalReference) -> Result<(), Box<dyn Error>> {
    // Did the bank get the payment? This works when the answer to `prepare` was lost.
    let status = client.payment_state_by_reference(reference).await?;
    println!("state {}", status.state);
    if status.state != PaymentState::InStatement {
        return Ok(());
    }
    // Being carried out: its row in the statement says how it ended.
    match client.statement_payment(&reference.clone().into()).await {
        Ok(row) => println!("{} {:?} {:?}", row.time, row.status, row.amount()),
        Err(ApiCallError::Api(api)) if api.status().as_u16() == 404 => {
            println!("not in the statement yet");
        }
        Err(err) => return Err(err.into()),
    }
    Ok(())
}
```

## A salary registry in batches

<!-- example: monobank/business_salary#batches -->
```rust
async fn registry(
    client: &Client,
    file: &str,
    kind: &str,
    period: &str,
    resume: Option<Resume>,
) -> Result<(), Box<dyn Error>> {
    let rows = recipients(&std::fs::read_to_string(file)?)?;
    let (from, to) = month(period)?;
    let sender = Iban::new(std::env::var("MONO_SENDER_IBAN")?);
    let kind = RegistryTypeAlias::new(kind);
    // Yours, unique in the company, the same in every batch of this registry. A new
    // reference would start a second registry, so a run that continues brings it back.
    let (reference, first, mut retry_key) = match resume {
        Some(r) => (r.reference, r.batch, Some(r.key)),
        None => {
            let new_reference = format!("salary-{period}-{}", Timestamp::now().as_second());
            (RegistryReference::new(new_reference), 1, None)
        }
    };
    println!("registry reference {reference}");
    for (index, part) in rows.chunks(MAX_BATCH_RECIPIENTS).enumerate() {
        let number = index + 1;
        if number < first {
            continue; // already with the bank
        }
        // Every batch repeats the name, the sender, the type and the period exactly.
        let batch = SalaryRegistryBatch::new(
            reference.clone(),
            sender.clone(),
            kind.clone(),
            from,
            to,
            part.to_vec(),
        )
        .name(registry_name(period));
        // One key per batch, printed before sending. After an error, send this batch
        // again with this key (the arguments above): a new key may add it twice.
        let key = match retry_key.take() {
            Some(key) => key,
            None => IdempotencyKey::new()?,
        };
        println!("batch {number}, key {key}");
        let accepted = client.submit_salary_registry_batch(&batch, &key).await?;
        println!("batch {number} in: registry {}", accepted.id);
    }
    // Every batch is sent: the registry becomes ADDED once they are all processed.
    client.finalize_salary_registry(&reference).await?;
    println!("registry {reference} is complete: sign it in the business cabinet or the app");
    Ok(())
}
```

Search a person in a registry the bank has taken for processing; `error_code` names the codes
of the refusals:

<!-- example: monobank/business_salary#recipient -->
```rust
async fn recipient(client: &Client, reference: &str, inn: &str) -> Result<(), Box<dyn Error>> {
    let search = RecipientSearch::new(
        RegistryReference::new(reference).into(),
        Inn::new(inn).into(),
    );
    match client.search_salary_registry_recipients(&search).await {
        // One person may be in a registry more than once, say with two accounts.
        Ok(found) => {
            println!("registry {}", found.registry_state);
            for row in &found.recipients {
                println!(
                    "{} {:?} receipt {:?}",
                    row.status,
                    row.amount(),
                    row.receipt_id
                );
                if row.status == RecipientPaymentStatus::Failed {
                    println!("  {} errors in the row", row.errors.len());
                }
            }
        }
        Err(ApiCallError::Api(api)) if api.code() == Some(error_code::REGISTRY_NOT_PROCESSED) => {
            println!("the registry is not with the bank yet: is it signed?");
        }
        Err(ApiCallError::Api(api)) if api.code() == Some(error_code::RECIPIENT_NOT_FOUND) => {
            println!("nobody with this tax number in the registry");
        }
        Err(err) => return Err(err.into()),
    }
    Ok(())
}
```

## Payslips

An employee needs a salary contact first (`FailureReason::ContactNotFound`). Every upload of a
month updates the same set; `send_payslips` shows the month to the employees.

<!-- example: monobank/business_payslips#upload -->
```rust
async fn upload(client: &Client, period: Period, file: &str) -> Result<(), Box<dyn Error>> {
    let employees = employees(&std::fs::read_to_string(file)?)?;
    // Every upload of a month goes into the same payslips: an employee already there is
    // updated. Sent once; sending the same part again after an error does no harm.
    for part in employees.chunks(MAX_BATCH_EMPLOYEES) {
        let upload = client
            .upload_payslips(&PayslipBatch::new(period, part.to_vec()))
            .await?;
        let stats = upload.batch_stats;
        println!(
            "{} taken, {} not",
            stats.success_in_batch, stats.failed_in_batch
        );
        for failed in &upload.failed_employees {
            let who = failed.identification.as_str();
            match &failed.reason {
                // The bank finds an employee through a salary contact: add one first.
                FailureReason::ContactNotFound => println!("no salary contact: {who}"),
                other => println!("not taken ({other}): {who}"),
            }
        }
    }
    Ok(())
}
```

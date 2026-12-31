//! corp-api for companies (business): salary contacts and salary registries.
//!
//! Without arguments it only reads: the registry types the company may create and the
//! number of its salary contacts. The other commands:
//!
//! - `search <text>`: contacts by tax number, document, name, card or IBAN.
//! - `add <last name> <first name> <tax number> <IBAN>`: a new salary contact.
//! - `delete <contact id>...`: delete contacts.
//! - `registry <file> <type> <YYYY-MM>`: a registry for that month from a file, sent in
//!   batches of up to 1000 people. It prints the registry's reference and each batch's
//!   key before sending. If a batch fails, `registry <file> <type> <YYYY-MM> <reference>
//!   <batch> <key>` continues the same registry: it skips the batches before `<batch>`,
//!   sends that one again with its printed key, and the rest with new keys.
//! - `registry-one <file> <type> <YYYY-MM>`: the same in one call, then its status.
//! - `recipient <registry reference> <tax number>`: one person's payment in a registry.
//!
//! The file has one person per line, `tax number;full name;IBAN;amount in hryvnias`
//! (`3096889974;Петренко Петро Петрович;UA...;25000.00`); blank lines and lines that
//! start with `#` are skipped. Registries are paid from `MONO_SENDER_IBAN`; the bank
//! pays one only after someone with the right signs it in the business cabinet or the
//! app. The commands that change data run only with
//! `MONO_ALLOW_SALARY=yes-change-real-salary-data`.
//!
//! ```sh
//! MONO_BUSINESS_TOKEN=... cargo run -p monobank --example business_salary --features business
//! MONO_BUSINESS_TOKEN=... MONO_SENDER_IBAN=UA... MONO_ALLOW_SALARY=yes-change-real-salary-data \
//!     cargo run -p monobank --example business_salary --features business -- \
//!     registry salary.csv <type> 2026-09
//! ```
//!
//! The program prints ids, statuses and counts. Where it prints a contact or a status
//! whole, it uses `Debug`, which hides names, tax numbers and the bank's free text; the
//! errors of `recipients` name a line, never its data.
//!
//! The pieces between `// region: name` and `// endregion` are shown on the
//! documentation site (the salary guide).

use std::error::Error;
use std::time::Duration;

use futures_util::TryStreamExt as _;
use monobank::business::payslips::Period;
use monobank::business::salary::{
    MAX_BATCH_RECIPIENTS, NewSalaryContact, RecipientPaymentStatus, RecipientSearch,
    RegistryReference, RegistryTypeAlias, SalaryContactId, SalaryRecipient, SalaryRegistryBatch,
    SalaryRegistryRequest,
};
use monobank::business::{
    Client, Currency, Date, Error as ApiCallError, Iban, IdempotencyKey, Inn, Money, Page,
    Timestamp, error_code,
};

/// The opt-in for the commands that change the company's data.
const ALLOW: &str = "yes-change-real-salary-data";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let client = Client::new(std::env::var("MONO_BUSINESS_TOKEN")?);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let writes = !matches!(args.as_slice(), [] | ["search" | "recipient", ..]);
    if writes && std::env::var("MONO_ALLOW_SALARY").as_deref() != Ok(ALLOW) {
        return Err(
            format!("this command changes real data: set MONO_ALLOW_SALARY={ALLOW}").into(),
        );
    }
    match args.as_slice() {
        [] => overview(&client).await,
        ["search", text] => search(&client, text).await,
        ["add", last, first, inn, iban] => add(&client, last, first, inn, iban).await,
        ["delete", ids @ ..] if !ids.is_empty() => delete(&client, ids).await,
        ["registry", file, kind, month] => registry(&client, file, kind, month, None).await,
        ["registry", file, kind, month, reference, batch, key] => {
            let resume = Resume {
                reference: RegistryReference::new(*reference),
                batch: batch
                    .parse()
                    .ok()
                    .filter(|n| *n >= 1)
                    .ok_or("<batch> counts from 1")?,
                key: key.parse()?,
            };
            registry(&client, file, kind, month, Some(resume)).await
        }
        ["registry-one", file, kind, month] => registry_one(&client, file, kind, month).await,
        ["recipient", reference, inn] => recipient(&client, reference, inn).await,
        _ => Err("unknown command: see the comment at the top of the example".into()),
    }
}

async fn overview(client: &Client) -> Result<(), Box<dyn Error>> {
    // region: types
    for kind in client.salary_registry_types().await? {
        // `alias` is what a registry sends as its type.
        println!(
            "{} {} (additional purpose: {})",
            kind.alias, kind.description, kind.additional_purpose_allowed
        );
    }
    // endregion

    // region: contacts
    // Every contact, 500 per call. A contact that cannot be read ends this with its error,
    // as an incomplete list would look like the whole one.
    let contacts: Vec<_> = client.salary_contacts_stream().try_collect().await?;
    println!("{} salary contacts", contacts.len());
    // endregion
    Ok(())
}

async fn search(client: &Client, text: &str) -> Result<(), Box<dyn Error>> {
    // region: search
    // At least 3 characters: a tax number, a document, a name, a card or an IBAN.
    let page = client
        .search_salary_contacts(text, Page::new(50, 0))
        .await?;
    for contact in &page.contacts {
        // `Debug` shows the id and the first letter of the name only.
        println!("{contact:?}");
    }
    if page.has_more == Some(true) {
        println!("more on the next page: Page::new(50, 50)");
    }
    // endregion
    Ok(())
}

// region: add
async fn add(
    client: &Client,
    last: &str,
    first: &str,
    inn: &str,
    iban: &str,
) -> Result<(), Box<dyn Error>> {
    let contact = NewSalaryContact::new(last, first, Inn::new(inn).into()).iban(Iban::new(iban));
    // Sent once: a repeat could add the person twice. After a network error, search
    // before you add again.
    client.create_salary_contact(&contact).await?;
    // The bank answers `{}`, not the contact: search for its id.
    let found: Vec<_> = client
        .search_salary_contacts_stream(inn)
        .try_collect()
        .await?;
    // The search also matches cards and IBANs, so a hit is not always the new contact.
    for contact in found {
        let again = client.salary_contact(&contact.id).await?;
        println!("matching contact: {}", again.id);
    }
    Ok(())
}
// endregion

// region: delete
async fn delete(client: &Client, ids: &[&str]) -> Result<(), Box<dyn Error>> {
    let ids: Vec<SalaryContactId> = ids.iter().map(|id| SalaryContactId::new(*id)).collect();
    // Repeated after a temporary failure. For one contact a 404 on a repeat is success;
    // for a list it stays an error: read the contacts before you try again.
    match ids.as_slice() {
        [one] => client.delete_salary_contact(one).await?,
        many => client.delete_salary_contacts(many).await?,
    }
    println!("deleted {}", ids.len());
    Ok(())
}
// endregion

// region: recipients
/// The people of a registry from text, one per line:
/// `tax number;full name;IBAN;amount in hryvnias`. The amount takes a decimal point or
/// a decimal comma (`25000.00`, `1234,5`). Blank lines and lines that start with `#` are
/// skipped. An error names the line, never its data: the file is personal data.
fn recipients(text: &str) -> Result<Vec<SalaryRecipient>, String> {
    let mut rows = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split(';').map(str::trim).collect();
        let [inn, name, iban, amount] = fields.as_slice() else {
            return Err(format!("line {number}: expected 4 fields separated by `;`"));
        };
        if inn.is_empty() || name.is_empty() || iban.is_empty() {
            return Err(format!(
                "line {number}: a tax number, a name and an IBAN are required"
            ));
        }
        let amount = Money::parse_major(&amount.replace(',', "."), Currency::UAH)
            .map_err(|_| format!("line {number}: the amount is not hryvnias like 25000.00"))?;
        rows.push(
            SalaryRecipient::new(Inn::new(*inn).into(), Iban::new(*iban), amount).full_name(*name),
        );
    }
    Ok(rows)
}
// endregion

/// The registry's name (`registryName`) for a month written `YYYY-MM`.
fn registry_name(period: &str) -> String {
    format!("Заробітна плата за {period}")
}

/// The first and the last day of a month written `YYYY-MM`.
fn month(text: &str) -> Result<(Date, Date), Box<dyn Error>> {
    let period: Period = text.parse()?;
    let first = Date::new(period.year(), period.month(), 1)?;
    Ok((first, first.last_of_month()))
}

/// Where a run that failed halfway stopped: the registry, the batch that failed
/// (counted from 1) and the key it was sent with.
struct Resume {
    reference: RegistryReference,
    batch: usize,
    key: IdempotencyKey,
}

// region: batches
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
// endregion

// region: one_call
async fn registry_one(
    client: &Client,
    file: &str,
    kind: &str,
    period: &str,
) -> Result<(), Box<dyn Error>> {
    let (from, to) = month(period)?;
    let registry = SalaryRegistryRequest::new(
        registry_name(period),
        Iban::new(std::env::var("MONO_SENDER_IBAN")?),
        RegistryTypeAlias::new(kind),
        from,
        to,
        recipients(&std::fs::read_to_string(file)?)?,
    );
    // A UUID, kept until you know the outcome: after an error, call again with it.
    let key = IdempotencyKey::new()?;
    println!("idempotency key {key}");
    let created = client.create_salary_registry(&registry, &key).await?;
    println!("registry {}", created.id);
    for _ in 0..10 {
        let status = client.salary_registry_status(&created.id).await?;
        // `Debug` hides the decline reason: the bank's text may name a person.
        println!("{status:?}");
        if status.status.is_final() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
    Ok(())
}
// endregion

// region: recipient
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
// endregion

#[cfg(test)]
mod tests {
    use monobank::business::salary::SalaryRecipient;
    use monobank::business::{Currency, Iban, Inn, Money};

    use super::recipients;

    fn row(inn: &str, name: &str, iban: &str, kopiyky: i64) -> SalaryRecipient {
        SalaryRecipient::new(
            Inn::new(inn).into(),
            Iban::new(iban),
            Money::new(kopiyky, Currency::UAH),
        )
        .full_name(name)
    }

    #[test]
    fn each_line_is_a_recipient_with_the_amount_in_hryvnias() {
        let text = "1111111111;Іваненко Іван Іванович;UA000000000000000000000000001;25000.00\n\
                    2222222222;Петренко Петро;UA000000000000000000000000002;1234.5\n";
        assert_eq!(
            recipients(text).unwrap(),
            vec![
                row(
                    "1111111111",
                    "Іваненко Іван Іванович",
                    "UA000000000000000000000000001",
                    2_500_000
                ),
                row(
                    "2222222222",
                    "Петренко Петро",
                    "UA000000000000000000000000002",
                    123_450
                ),
            ]
        );
    }

    #[test]
    fn a_decimal_comma_is_read_as_a_spreadsheet_writes_it() {
        let text = "1111111111;Іваненко Іван;UA000000000000000000000000001;1,50";
        assert_eq!(
            recipients(text).unwrap(),
            vec![row(
                "1111111111",
                "Іваненко Іван",
                "UA000000000000000000000000001",
                150
            )]
        );
    }

    #[test]
    fn spaces_around_fields_blank_lines_and_comments_are_skipped() {
        let text = "# ІПН;ПІБ;IBAN;сума\n\n  1111111111 ; Іваненко Іван ; UA000000000000000000000000001 ; 100 \r\n";
        assert_eq!(
            recipients(text).unwrap(),
            vec![row(
                "1111111111",
                "Іваненко Іван",
                "UA000000000000000000000000001",
                10_000
            )]
        );
    }

    #[test]
    fn nothing_to_pay_is_an_empty_list() {
        assert_eq!(recipients("").unwrap(), Vec::new());
        assert_eq!(recipients("\n# only a comment\n").unwrap(), Vec::new());
    }

    #[test]
    fn a_line_with_other_than_four_fields_is_an_error_naming_the_line_not_its_data() {
        let text = "1111111111;Іваненко Іван;UA000000000000000000000000001;100\n\
                    2222222222;Петренко Петро;UA000000000000000000000000002\n";
        let err = recipients(text).unwrap_err();
        assert!(err.contains("line 2"), "{err}");
        assert!(
            !err.contains("2222222222") && !err.contains("Петренко"),
            "{err}"
        );
        let err = recipients("1;2;3;4;5").unwrap_err();
        assert!(err.contains("line 1"), "{err}");
    }

    #[test]
    fn an_amount_that_is_not_hryvnias_and_kopiyky_is_an_error_naming_the_line() {
        for amount in ["", "abc", "1.505", "₴100", "1 000"] {
            let text = format!("\n1111111111;Іваненко Іван;UA000000000000000000000000001;{amount}");
            let err = recipients(&text).unwrap_err();
            assert!(err.contains("line 2"), "{amount}: {err}");
            assert!(!err.contains("1111111111"), "{err}");
        }
    }

    #[test]
    fn an_empty_tax_number_name_or_iban_is_an_error() {
        for text in [
            ";Іваненко Іван;UA000000000000000000000000001;100",
            "1111111111; ;UA000000000000000000000000001;100",
            "1111111111;Іваненко Іван;;100",
        ] {
            let err = recipients(text).unwrap_err();
            assert!(err.contains("line 1"), "{text}: {err}");
        }
    }
}

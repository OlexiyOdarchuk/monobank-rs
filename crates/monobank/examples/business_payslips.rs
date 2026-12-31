//! corp-api for companies (business): payslips. Upload a month's payslips, send them to
//! the employees' app, and read one back as PDF.
//!
//! - `upload <YYYY-MM> <file>`: the month's payslips from a file, in parts of up to
//!   1000 employees.
//! - `status <YYYY-MM>`: where the month's payslips are, with counts.
//! - `send <YYYY-MM>`: show the month's payslips to the employees in the app.
//! - `pdf <YYYY-MM> <tax or passport number>`: one employee's payslip, written to
//!   `payslip-<YYYY-MM>-<number>.pdf`.
//! - `delete <YYYY-MM> <tax or passport number>...`: delete some employees' payslips.
//! - `delete-month <YYYY-MM>`: delete the month's payslips. It cannot be undone, so it
//!   needs its own opt-in, `MONO_ALLOW_PAYSLIPS=yes-delete-a-whole-month-for-good`.
//!
//! The file has one payslip line per line, `tax or passport number;line;value;unit`
//! (`3096889974;Базова зарплата;50000;грн`); the unit may be left out. Lines of one
//! employee are shown in the order of the file. Blank lines and lines that start with
//! `#` are skipped. `upload`, `send` and `delete` run only with
//! `MONO_ALLOW_PAYSLIPS=yes-change-real-payslips`.
//!
//! ```sh
//! MONO_BUSINESS_TOKEN=... cargo run -p monobank --example business_payslips --features business -- status 2026-01
//! MONO_BUSINESS_TOKEN=... MONO_ALLOW_PAYSLIPS=yes-change-real-payslips \
//!     cargo run -p monobank --example business_payslips --features business -- upload 2026-01 payslips.csv
//! ```
//!
//! The program prints counts and statuses. It prints the tax or passport numbers of the
//! employees the bank did not take, as you need them to add their salary contacts; the
//! errors of `employees` name a line, never its data.
//!
//! The pieces between `// region: name` and `// endregion` are shown on the
//! documentation site (the payslips guide).

use std::error::Error;

use monobank::business::Client;
use monobank::business::payslips::{
    FailureReason, Identification, MAX_BATCH_EMPLOYEES, PayslipAttribute, PayslipBatch,
    PayslipEmployee, Period,
};

/// The opt-in for the commands that change the payslips or show them to people.
const ALLOW: &str = "yes-change-real-payslips";

/// The opt-in for `delete-month`, which deletes a whole month for good.
const ALLOW_DELETE_MONTH: &str = "yes-delete-a-whole-month-for-good";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let client = Client::new(std::env::var("MONO_BUSINESS_TOKEN")?);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let needed = match args.as_slice() {
        [] | ["status" | "pdf", ..] => None,
        ["delete-month", ..] => Some(ALLOW_DELETE_MONTH),
        _ => Some(ALLOW),
    };
    if let Some(value) = needed
        && std::env::var("MONO_ALLOW_PAYSLIPS").as_deref() != Ok(value)
    {
        return Err(
            format!("this command changes real payslips: set MONO_ALLOW_PAYSLIPS={value}").into(),
        );
    }
    match args.as_slice() {
        ["upload", month, file] => upload(&client, month.parse()?, file).await,
        ["status", month] => status(&client, month.parse()?).await,
        ["send", month] => send(&client, month.parse()?).await,
        ["pdf", month, who] => pdf(&client, month.parse()?, who).await,
        ["delete", month, who @ ..] if !who.is_empty() => {
            let who: Vec<Identification> = who.iter().map(|id| Identification::new(*id)).collect();
            // Employees that are not in the month's payslips are ignored.
            client.delete_payslips(month.parse()?, &who).await?;
            println!(
                "deleted the payslips of {} employees, if they were there",
                who.len()
            );
            Ok(())
        }
        ["delete-month", month] => {
            // Every payslip of the month, for good.
            client.delete_payslip_import(month.parse()?).await?;
            println!("deleted every payslip of {month}");
            Ok(())
        }
        _ => Err("unknown command: see the comment at the top of the example".into()),
    }
}

// region: employees
/// The payslips of a month from text, one payslip line per line:
/// `tax or passport number;line;value;unit`, the unit optional. The lines of one
/// employee keep the order of the text; employees come in the order they first appear.
/// Blank lines and lines that start with `#` are skipped. An error names the line, never
/// its data: the file is personal data.
fn employees(text: &str) -> Result<Vec<PayslipEmployee>, String> {
    let mut grouped: Vec<(&str, Vec<PayslipAttribute>)> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split(';').map(str::trim).collect();
        let (who, name, value, unit) = match fields.as_slice() {
            [who, name, value] => (*who, *name, *value, ""),
            [who, name, value, unit] => (*who, *name, *value, *unit),
            _ => {
                return Err(format!(
                    "line {number}: expected 3 or 4 fields separated by `;`"
                ));
            }
        };
        if who.is_empty() || name.is_empty() {
            return Err(format!(
                "line {number}: the number and the line's name are required"
            ));
        }
        let at = match grouped.iter().position(|(seen, _)| *seen == who) {
            Some(at) => at,
            None => {
                grouped.push((who, Vec::new()));
                grouped.len() - 1
            }
        };
        let Some((_, lines)) = grouped.get_mut(at) else {
            continue;
        };
        // Shown in the order of `sortOrder`, lower first: the order of the file.
        let order =
            u32::try_from(lines.len() + 1).map_err(|_| format!("line {number}: too many lines"))?;
        let mut attribute = PayslipAttribute::new(name, order).value(value);
        if !unit.is_empty() {
            attribute = attribute.suffix(unit);
        }
        lines.push(attribute);
    }
    Ok(grouped
        .into_iter()
        .map(|(who, lines)| PayslipEmployee::new(Identification::new(who), lines))
        .collect())
}
// endregion

// region: upload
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
// endregion

// region: status
async fn status(client: &Client, period: Period) -> Result<(), Box<dyn Error>> {
    let import = client.payslip_import_status(period).await?;
    println!(
        "{} {}: {} employees, {} taken, {} not",
        import.period,
        import.status,
        import.total_employees,
        import.total_success_employees,
        import.total_failed_employees
    );
    Ok(())
}
// endregion

// region: send
async fn send(client: &Client, period: Period) -> Result<(), Box<dyn Error>> {
    // The employees see the payslips in the app; the month becomes SENT.
    let sent = client.send_payslips(period).await?;
    match sent.employees_sent {
        Some(count) => println!("{period} sent to {count} employees"),
        None => println!("{period} sent"),
    }
    Ok(())
}
// endregion

// region: pdf
async fn pdf(client: &Client, period: Period, who: &str) -> Result<(), Box<dyn Error>> {
    let document = client
        .payslip_pdf(&Identification::new(who), period)
        .await?;
    // One file per person, so one payslip does not overwrite another; only letters and
    // digits of the number go into the name.
    let name: String = who.chars().filter(char::is_ascii_alphanumeric).collect();
    let file = format!("payslip-{period}-{name}.pdf");
    std::fs::write(&file, document)?;
    println!("written to {file}");
    Ok(())
}
// endregion

#[cfg(test)]
mod tests {
    use monobank::business::payslips::{Identification, PayslipAttribute, PayslipEmployee};

    use super::employees;

    #[test]
    fn lines_are_grouped_by_employee_in_the_order_they_first_appear() {
        let text = "1111111111;Базова зарплата;50000;грн\n\
                    2222222222;Базова зарплата;40000;грн\n\
                    1111111111;Відпрацьовано;21;днів\n";
        assert_eq!(
            employees(text).unwrap(),
            vec![
                PayslipEmployee::new(
                    Identification::new("1111111111"),
                    vec![
                        PayslipAttribute::new("Базова зарплата", 1)
                            .value("50000")
                            .suffix("грн"),
                        PayslipAttribute::new("Відпрацьовано", 2)
                            .value("21")
                            .suffix("днів"),
                    ],
                ),
                PayslipEmployee::new(
                    Identification::new("2222222222"),
                    vec![
                        PayslipAttribute::new("Базова зарплата", 1)
                            .value("40000")
                            .suffix("грн")
                    ],
                ),
            ]
        );
    }

    #[test]
    fn the_unit_is_optional() {
        let text = "1111111111;Посада;Бухгалтер\n1111111111;Премія;5000;\n";
        assert_eq!(
            employees(text).unwrap(),
            vec![PayslipEmployee::new(
                Identification::new("1111111111"),
                vec![
                    PayslipAttribute::new("Посада", 1).value("Бухгалтер"),
                    PayslipAttribute::new("Премія", 2).value("5000"),
                ],
            )]
        );
    }

    #[test]
    fn spaces_blank_lines_and_comments_are_skipped() {
        let text = "# ІПН;рядок;значення;одиниця\n\n 1111111111 ; Премія ; 5000 ; грн \r\n";
        assert_eq!(
            employees(text).unwrap(),
            vec![PayslipEmployee::new(
                Identification::new("1111111111"),
                vec![
                    PayslipAttribute::new("Премія", 1)
                        .value("5000")
                        .suffix("грн")
                ],
            )]
        );
        assert_eq!(employees("").unwrap(), Vec::new());
    }

    #[test]
    fn a_line_with_too_few_or_too_many_fields_is_an_error_naming_the_line_not_its_data() {
        for text in [
            "1111111111;Премія;5000\n2222222222;Премія\n",
            "1111111111;Премія;5000\n2222222222;Премія;1;грн;зайве\n",
        ] {
            let err = employees(text).unwrap_err();
            assert!(err.contains("line 2"), "{err}");
            assert!(!err.contains("2222222222"), "{err}");
        }
    }

    #[test]
    fn an_empty_identification_or_line_name_is_an_error() {
        for text in [";Премія;5000", "1111111111; ;5000"] {
            let err = employees(text).unwrap_err();
            assert!(err.contains("line 1"), "{text}: {err}");
        }
    }
}

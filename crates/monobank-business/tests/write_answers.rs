//! What every call that changes something tells its caller for each kind of answer, through
//! both clients (`monobank_core::write_answers` has the kinds and the rules).

#![cfg(all(feature = "tokio", feature = "blocking"))]

use std::path::Path;

use jiff::civil::date;
use monobank_business::payments::{PaymentReceiver, PaymentRequest};
use monobank_business::payslips::{
    Identification, PayslipAttribute, PayslipBatch, PayslipEmployee, Period,
};
use monobank_business::salary::{
    NewSalaryContact, RegistryReference, RegistryTypeAlias, SalaryContactId, SalaryRecipient,
    SalaryRegistryBatch, SalaryRegistryRequest,
};
use monobank_business::webhooks::WebhookSettings;
use monobank_business::{Client, Currency, Iban, IdempotencyKey, Inn, Money, Secret, blocking};
use monobank_core::write_answers::Repeat::{DeleteList, DeleteOne, Key, Never};
use monobank_core::write_answers::{Bank, Reply, Table, names_what_was_made};

const UUID: &str = "123e4567-e89b-12d3-a456-426614174000";

#[tokio::test]
async fn every_write_says_whether_it_may_have_been_done() {
    let bank = Bank::default();
    let client = monobank_core::__client_of!(bank, Client::builder("token"));
    let blocking = monobank_core::__client_of!(bank, blocking::Client::builder("token"));
    let key: IdempotencyKey = UUID.parse().unwrap();
    let iban = Iban::new("UA293220010000026000000000001");
    let other = Iban::new("UA213223130000026007233566001");
    let price = Money::new(150_000, Currency::UAH);
    let day = date(2026, 1, 1);
    let january = Period::new(2026, 1).unwrap();
    let payment = PaymentRequest::new(
        iban.clone(),
        PaymentReceiver::new(other.clone(), "21133352", "ТОВ Приклад"),
        "Оплата за рахунком 42, без ПДВ",
        price,
    );
    let employee = Identification::new("3262002039");
    let bonus = PayslipAttribute::new("Премія", "10000", 1);
    let payslips = PayslipBatch::new(
        january,
        vec![PayslipEmployee::new(employee.clone(), vec![bonus])],
    );
    let person = Inn::new("3096889974");
    let contact =
        NewSalaryContact::new("Петренко", "Петро", person.clone().into()).iban(other.clone());
    let contact_id = SalaryContactId::new(UUID);
    let recipients =
        vec![SalaryRecipient::new(person.into(), other, price).full_name("Петренко Петро")];
    let salary = RegistryTypeAlias::new("salary");
    let reference = RegistryReference::new("reg-1");
    let registry = SalaryRegistryRequest::new(
        "Зарплата",
        iban.clone(),
        salary.clone(),
        day,
        day,
        recipients.clone(),
    );
    let batch = SalaryRegistryBatch::new(reference.clone(), iban, salary, day, day, recipients);
    let webhook = WebhookSettings::new(
        "client-id",
        Secret::new("token-secret"),
        Secret::new("signing-secret"),
        "https://api.company.example/webhooks/token",
        "https://api.company.example/webhooks/payments",
    );
    let mut table = Table::default();
    monobank_core::__every_write_answers!(table, bank, client, blocking;
        prepare_payment(&payment, &key) => Key(UUID), 200, r#"{"id":"p"}"#;
        upload_payslips(&payslips) => Never, 200, r#"{"result":{"status":"LOADED",
            "batchStats":{"employeesInBatch":1,"successInBatch":1,"failedInBatch":0},
            "overallStats":{"totalEmployees":1,"totalSuccessEmployees":1,"totalFailedEmployees":0}}}"#;
        delete_payslips(january, std::slice::from_ref(&employee)) => DeleteList, 200;
        delete_payslip_import(january) => DeleteOne, 200;
        send_payslips(january) =>
            Never, 200, r#"{"result":{"status":"SENT","employeesSent":1}}"#;
        create_salary_contact(&contact) => Never, 200;
        delete_salary_contact(&contact_id) => DeleteOne, 200;
        delete_salary_contacts(std::slice::from_ref(&contact_id)) => DeleteList, 200;
        create_salary_registry(&registry, &key) => Key(UUID), 200, r#"{"id":"r"}"#;
        submit_salary_registry_batch(&batch, &key) => Key(UUID), 200, r#"{"id":"r"}"#;
        finalize_salary_registry(&reference) => Never, 200;
        save_webhook(&webhook) => Never, 200;
    );
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    table.finish(
        &src,
        &[
            "accounts",
            "account",
            "account_balances",
            "statement",
            "statement_payment",
            "payment_state",
            "payment_state_by_reference",
            "payslip_import_status",
            "payslip_pdf",
            "salary_contacts",
            "search_salary_contacts",
            "salary_contact",
            "salary_registry_types",
            "salary_registry_status",
            "search_salary_registry_recipients",
        ],
    );

    // The bank refuses, but sends the id of what it made.
    let made = [Reply::new(
        200,
        r#"{"errCode":"X","errText":"no","id":"made-1"}"#,
    )];
    macro_rules! named {
        ($($call:ident($($arg:expr),*);)*) => {$(
            for (_, result, _) in monobank_core::__with_both!(bank, &made, client, blocking;
                $call($($arg),*))
            {
                names_what_was_made(&result, "id");
            }
        )*};
    }
    named!(
        prepare_payment(&payment, &key);
        create_salary_registry(&registry, &key);
        submit_salary_registry_batch(&batch, &key);
    );
}

//! No call takes the bank's refusal sent with a success status for an answer, whatever
//! stands beside its `errCode`: every pure call, which both clients run, is given one.

#![cfg(feature = "tokio")]

use jiff::civil::date;
use monobank_business::payments::{PaymentReceiver, PaymentRequest};
use monobank_business::payslips::{
    Identification, PayslipAttribute, PayslipBatch, PayslipEmployee, Period,
};
use monobank_business::salary::{
    NewSalaryContact, RecipientSearch, RegistryReference, RegistryTypeAlias, SalaryContactId,
    SalaryRecipient, SalaryRegistryBatch, SalaryRegistryId, SalaryRegistryRequest,
};
use monobank_business::statement::{PaymentLookup, StatementQuery};
use monobank_business::webhooks::WebhookSettings;
use monobank_business::{
    Currency, ExternalReference, Iban, IdempotencyKey, Inn, Money, Page, PaymentId, Secret,
    Timestamp, calls,
};

const UUID: &str = "123e4567-e89b-12d3-a456-426614174000";

#[test]
fn every_call_tells_a_refusal_from_an_answer() {
    let iban = Iban::new("UA293220010000026000000000001");
    let other = Iban::new("UA213223130000026007233566001");
    let key: IdempotencyKey = UUID.parse().unwrap();
    let day = date(2026, 1, 1);
    let january_first = Timestamp::from_second(1_767_225_600).unwrap();
    let january = Period::new(2026, 1).unwrap();
    let employee = Identification::new("3262002039");
    let payment = PaymentRequest::new(
        iban.clone(),
        PaymentReceiver::new(other.clone(), "21133352", "ТОВ Приклад"),
        "Оплата за рахунком 42, без ПДВ",
        Money::new(150_000, Currency::UAH),
    );
    let payslips = PayslipBatch::new(
        january,
        vec![PayslipEmployee::new(
            employee.clone(),
            vec![PayslipAttribute::new("Премія", 1).value("10000")],
        )],
    );
    let contact = NewSalaryContact::new(Inn::new("3096889974").into())
        .last_name("Петренко")
        .first_name("Петро")
        .iban(other.clone());
    let contact_id = SalaryContactId::new(UUID);
    let recipient = SalaryRecipient::new(
        Inn::new("3096889974").into(),
        other,
        Money::new(100, Currency::UAH),
    )
    .full_name("Петренко Петро Петрович");
    let salary = RegistryTypeAlias::new("salary");
    let reference = RegistryReference::new("reg-1");
    let registry = SalaryRegistryRequest::new(
        "Зарплата",
        iban.clone(),
        salary.clone(),
        day,
        day,
        vec![recipient.clone()],
    );
    let batch = SalaryRegistryBatch::new(
        reference.clone(),
        iban.clone(),
        salary,
        day,
        day,
        vec![recipient],
    );
    let search = RecipientSearch::new(
        SalaryRegistryId::new(UUID).into(),
        Inn::new("3096889974").into(),
    );
    let webhook = WebhookSettings::new("client-id")
        .token_secret(Secret::new("token-secret"))
        .signing_secret(Secret::new("signing-secret"))
        .token_url("https://api.company.example/webhooks/token")
        .hook_url("https://api.company.example/webhooks/payments");
    monobank_core::__every_call_refuses!(calls;
        accounts(),
        account(&iban),
        account_balances(&iban, day, date(2026, 1, 31)),
        statement(&iban, &StatementQuery::since(january_first)),
        statement_payment(&PaymentLookup::Id(PaymentId::new("p-1"))),
        prepare_payment(&payment, &key),
        payment_state(&PaymentId::new("p-1")),
        payment_state_by_reference(&ExternalReference::new("invoice-42")),
        upload_payslips(&payslips),
        delete_payslips(january, std::slice::from_ref(&employee)),
        payslip_import_status(january),
        delete_payslip_import(january),
        send_payslips(january),
        payslip_pdf(&employee, january),
        salary_contacts(Page::new(10, 0)),
        search_salary_contacts("Петренко", Page::new(10, 0)),
        salary_contact(&contact_id),
        create_salary_contact(&contact),
        delete_salary_contact(&contact_id),
        delete_salary_contacts(std::slice::from_ref(&contact_id)),
        create_salary_registry(&registry, &key),
        salary_registry_types(),
        salary_registry_status(&SalaryRegistryId::new(UUID)),
        submit_salary_registry_batch(&batch, &key),
        finalize_salary_registry(&reference),
        search_salary_registry_recipients(&search),
        save_webhook(&webhook),
    );
}

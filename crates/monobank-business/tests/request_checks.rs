//! What is refused before sending, and what is not: the rules are the spec's, and what
//! cannot be a value at all.

#![allow(
    clippy::panic,
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use jiff::civil::{Date, date};
use monobank_business::payments::{PaymentReceiver, PaymentRequest, UltimateDebit};
use monobank_business::payslips::{
    Identification, PayslipAttribute, PayslipBatch, PayslipEmployee, Period,
};
use monobank_business::salary::{
    NewSalaryContact, RecipientSearch, RegistryReference, RegistryTypeAlias, SalaryRecipient,
    SalaryRegistryBatch, SalaryRegistryRequest,
};
use monobank_business::statement::StatementQuery;
use monobank_business::{
    CardNumber, Currency, Document, DocumentType, Error, ExternalReference, Iban, IdempotencyKey,
    Inn, Money, Page, PaymentId, PersonId, Timestamp, calls,
};
use monobank_core::{ApiRequest, Call};

const SENDER: &str = "UA293220010000026000000000001";
const RECEIVER: &str = "UA213223130000026007233566001";

fn key() -> IdempotencyKey {
    "123e4567-e89b-12d3-a456-426614174000".parse().unwrap()
}

/// The text of the refusal, which must not quote `value`.
fn refused<T>(call: Result<Call<T>, Error>, value: &str) -> String {
    match call.map(|_| ()) {
        Err(Error::InvalidRequest(error)) => {
            let text = error.to_string();
            assert!(
                monobank_core::is_blank(value) || !text.contains(value),
                "{text}"
            );
            text
        }
        other => panic!("{value:?}: {other:?}"),
    }
}

fn taken<T>(call: Result<Call<T>, Error>, value: &str) {
    if let Err(error) = call {
        panic!("{value:?}: {error}");
    }
}

fn january() -> Period {
    Period::new(2026, 1).unwrap()
}

fn hryvnia() -> Money {
    Money::new(100, Currency::UAH)
}

fn pay_to(code: &str, name: &str) -> PaymentRequest {
    PaymentRequest::new(
        Iban::new(SENDER),
        PaymentReceiver::new(Iban::new(RECEIVER), code, name),
        "Оплата за рахунком 42, без ПДВ",
        hryvnia(),
    )
}

fn pay(
    payment: &PaymentRequest,
) -> Result<Call<monobank_business::payments::PreparedPayment>, Error> {
    calls::prepare_payment(payment, &key())
}

fn row(person: Inn) -> SalaryRecipient {
    SalaryRecipient::new(person.into(), Iban::new(RECEIVER), hryvnia())
        .full_name("Петренко Петро Петрович")
}

fn registry(
    name: &str,
    from: Date,
    to: Date,
    row: SalaryRecipient,
) -> Result<Call<monobank_business::salary::SalaryRegistryCreated>, Error> {
    let registry = SalaryRegistryRequest::new(
        name,
        Iban::new(SENDER),
        RegistryTypeAlias::new("salary"),
        from,
        to,
        vec![row],
    );
    calls::create_salary_registry(&registry, &key())
}

fn batch(
    reference: &str,
    name: &str,
    from: Date,
    row: SalaryRecipient,
) -> Result<Call<monobank_business::salary::SalaryRegistryBatchAccepted>, Error> {
    let batch = SalaryRegistryBatch::new(
        RegistryReference::new(reference),
        Iban::new(SENDER),
        RegistryTypeAlias::new("salary"),
        from,
        date(2026, 1, 31),
        vec![row],
    )
    .name(name);
    calls::submit_salary_registry_batch(&batch, &key())
}

/// An IBAN is a country, two check digits and up to 30 letters or digits (ISO 13616); a
/// Ukrainian one has 29 characters, as every example of the spec.
#[test]
fn an_iban_has_the_form_of_one() {
    let payment = |sender: &str, receiver: &str| {
        pay(&PaymentRequest::new(
            Iban::new(sender),
            PaymentReceiver::new(Iban::new(receiver), "21133352", "ТОВ Приклад"),
            "Оплата за рахунком 42, без ПДВ",
            hryvnia(),
        ))
    };
    let since = StatementQuery::since(Timestamp::from_second(1_767_225_600).unwrap());
    let person = || Inn::new("3096889974");
    let contact = |iban: &str| {
        let contact = NewSalaryContact::new(person().into())
            .last_name("Петренко")
            .first_name("Петро")
            .iban(Iban::new(iban));
        calls::create_salary_contact(&contact)
    };
    for good in [SENDER, RECEIVER, "GB82WEST12345698765432"] {
        taken(payment(good, good), good);
        taken(contact(good), good);
        taken(calls::account(&Iban::new(good)), good);
    }
    for bad in [
        "",
        " ",
        "21133352",
        "UA21322313000002600723356600",
        "UA2132231300000260072335660011",
        "ua213223130000026007233566001",
        "UA21 3223 1300 0002 6007 2335 6600 1",
        "GB82WEST1234569876543212345678901234",
        "UA21322313000002600723356600\u{0}",
    ] {
        refused(payment(bad, RECEIVER), bad);
        refused(payment(SENDER, bad), bad);
        refused(contact(bad), bad);
        refused(calls::account(&Iban::new(bad)), bad);
        refused(calls::statement(&Iban::new(bad), &since), bad);
        let january = (date(2026, 1, 1), date(2026, 1, 31));
        refused(
            calls::account_balances(&Iban::new(bad), january.0, january.1),
            bad,
        );
        let to = SalaryRecipient::new(person().into(), Iban::new(bad), hryvnia())
            .full_name("Петренко Петро Петрович");
        refused(registry("Зарплата", january.0, january.1, to.clone()), bad);
        refused(batch("reg-1", "Зарплата", january.0, to), bad);
    }
}

/// "РНОКПП (ІПН) одержувача, 10 цифр" (`SearchSalaryRegistryRecipientRequest.inn`).
#[test]
fn a_tax_number_is_ten_digits() {
    let january = (date(2026, 1, 1), date(2026, 1, 31));
    let search = |inn: &str| {
        calls::search_salary_registry_recipients(&RecipientSearch::new(
            RegistryReference::new("reg-1").into(),
            Inn::new(inn).into(),
        ))
    };
    let contact = |inn: &str| {
        let contact = NewSalaryContact::new(Inn::new(inn).into())
            .last_name("Петренко")
            .first_name("Петро");
        calls::create_salary_contact(&contact)
    };
    for good in ["3096889974", "0000000001"] {
        taken(search(good), good);
        taken(contact(good), good);
        taken(
            registry("З", january.0, january.1, row(Inn::new(good))),
            good,
        );
        taken(batch("reg-1", "З", january.0, row(Inn::new(good))), good);
    }
    for bad in [
        "",
        " ",
        "309688997",
        "30968899741",
        "309688997X",
        " 3096889974",
        "٣٠٩٦٨٨٩٩٧٤",
    ] {
        refused(search(bad), bad);
        refused(contact(bad), bad);
        refused(registry("З", january.0, january.1, row(Inn::new(bad))), bad);
        refused(batch("reg-1", "З", january.0, row(Inn::new(bad))), bad);
    }
}

/// The receiver's code and name are both text. A name that is a code (8 digits of a
/// company, 9 of an ID card, 10 of a person) and a code that is a name are the two swapped.
/// The spec says no more of either: a name may have no letters, and a passport number may
/// have no digits (ICAO Doc 9303: letters and digits, in any mix).
#[test]
fn a_swapped_code_and_name_are_refused() {
    for (code, name) in [
        ("21133352", "ТОВ \"Приклад\""),
        ("3096889974", "Петренко Петро"),
        ("123456789", "24 Години"),
        ("АБ123456", "Li"),
        ("21133352", "365"),
        ("21133352", "1+1"),
        ("21133352", "1234567"),
        ("21133352", "12345678901"),
        ("21133352", "2113 3352"),
        ("CFGHJKLMN", "Schmidt Anna"),
    ] {
        taken(pay(&pay_to(code, name)), code);
    }
    for (code, name) in [
        ("ТОВ \"Приклад\"", "21133352"),
        ("ТОВ \"Приклад 24\"", "21133352"),
        ("Петренко Петро", "3096889974"),
        ("ТОВ Приклад", "ТОВ Приклад"),
        ("21133352", "21133352"),
        ("АБ123456", "123456789"),
        ("CFGHJKLMN", " 3096889974 "),
        ("Li Na", "Li Na"),
    ] {
        refused(pay(&pay_to(code, name)), code);
    }
}

/// The same two texts of `UltimateDebitDto`: "ЄДРПОУ, ІПН або документ" and a name.
#[test]
fn a_swapped_id_and_name_of_the_payer_are_refused() {
    let by = |id: &str, name: &str| {
        pay(&pay_to("21133352", "ТОВ Приклад").ultimate_debit(UltimateDebit::new(id, name)))
    };
    for (id, name) in [
        ("3096889974", "Петренко Петро"),
        ("АБ123456", "Петренко Петро"),
        ("CFGHJKLMN", "Schmidt Anna"),
    ] {
        taken(by(id, name), id);
    }
    for (id, name) in [
        ("Петренко Петро", "3096889974"),
        ("ТОВ \"Приклад 24\"", "21133352"),
        ("Петренко Петро", "Петренко Петро"),
    ] {
        refused(by(id, name), id);
    }
}

/// Names that are set by name can be left out: refused then, as is a payslip's value.
#[test]
fn a_name_or_value_that_was_not_set_is_refused() {
    let person = || NewSalaryContact::without_person();
    for contact in [
        person(),
        person().last_name("Петренко"),
        person().first_name("Петро"),
    ] {
        refused(calls::create_salary_contact(&contact), "a name");
    }
    let payslip = |line| {
        calls::upload_payslips(&PayslipBatch::new(
            Period::new(2026, 1).unwrap(),
            vec![PayslipEmployee::new(Identification::new("e"), vec![line])],
        ))
    };
    refused(payslip(PayslipAttribute::new("Премія", 1)), "no value");
    taken(payslip(PayslipAttribute::new("Премія", 1).value("")), "");
}

/// The spec gives the purpose a length only: lines and tabs are its text too.
#[test]
fn a_purpose_may_have_lines_and_tabs() {
    let pay_for = |purpose: &str| {
        pay(&PaymentRequest::new(
            Iban::new(SENDER),
            PaymentReceiver::new(Iban::new(RECEIVER), "21133352", "ТОВ Приклад"),
            purpose,
            hryvnia(),
        ))
    };
    for good in [
        "Рахунок 42\nбез ПДВ",
        "Рахунок 42\r\nбез ПДВ",
        "Рахунок\t42",
    ] {
        taken(pay_for(good), good);
    }
    for bad in [
        "Рахунок\u{0}42",
        "Рахунок\u{1b}42",
        "Рахунок\u{7f}42",
        "\n\n\n\n\n\n",
    ] {
        refused(pay_for(bad), bad);
    }
}

/// `additionalInfo` has the pattern `.{6,130}`: in ECMA-262, the dialect of the spec's
/// patterns, `.` is any character but the line terminators LF, CR, U+2028 and U+2029.
#[test]
fn additional_info_is_what_its_pattern_takes() {
    let info = |text: &str| pay(&pay_to("21133352", "ТОВ Приклад").additional_info(text));
    for good in ['\t', '\u{b}', '\u{c}', '\u{85}', '\0', '\u{1b}', '\u{a0}'] {
        let text = format!("Грудень{good}2026");
        taken(info(&text), &text);
    }
    taken(info("      "), "      ");
    for bad in ['\n', '\r', '\u{2028}', '\u{2029}'] {
        let text = format!("Грудень{bad}2026");
        refused(info(&text), &text);
    }
}

/// The spec says nothing against a blank one: left to the bank.
#[test]
fn a_blank_pay_code_name_or_card_is_the_banks_to_refuse() {
    let good = || pay_to("21133352", "ТОВ Приклад");
    taken(pay(&good().pay_code("   ")), "   ");
    taken(pay(&good().pay_code("058")), "058");
    // Its length is in the spec: 3.
    for bad in ["", "  ", "    "] {
        refused(pay(&good().pay_code(bad)), bad);
    }
    let person = || Inn::new("3096889974").into();
    for (last, first) in [("", "Петро"), ("Петренко", " "), ("\u{a0}", "")] {
        let contact = NewSalaryContact::new(person())
            .last_name(last)
            .first_name(first);
        taken(calls::create_salary_contact(&contact), last);
    }
    for card in ["", " "] {
        let contact = NewSalaryContact::new(person())
            .last_name("Петренко")
            .first_name("Петро")
            .pan(CardNumber::new(card));
        taken(calls::create_salary_contact(&contact), card);
    }
}

#[test]
fn a_blank_payer_is_refused() {
    let payment =
        pay_to("21133352", "ТОВ Приклад").ultimate_debit(UltimateDebit::new("3096889974", "   "));
    refused(pay(&payment), "   ");
}

/// `inn`: "ІПН (РНОКПП) отримувача, якщо не вказано документ". A person without one goes by
/// `documentType` and `documentNumber` alone, and the refusal of a wrong `inn` says so.
#[test]
fn a_person_without_a_tax_number_goes_by_a_document() {
    let (from, to) = (date(2026, 1, 1), date(2026, 1, 31));
    let recipient = |person: PersonId| {
        SalaryRecipient::new(person, Iban::new(RECEIVER), hryvnia())
            .full_name("Петренко Петро Петрович")
    };
    let search = |person: PersonId| {
        calls::search_salary_registry_recipients(&RecipientSearch::new(
            RegistryReference::new("reg-1").into(),
            person,
        ))
    };
    let contact = |person: PersonId| {
        calls::create_salary_contact(
            &NewSalaryContact::new(person)
                .last_name("Петренко")
                .first_name("Петро"),
        )
    };
    let document = || PersonId::from(Document::new(DocumentType::IdCard, "000123456"));
    let json = |request: &ApiRequest| -> serde_json::Value {
        serde_json::from_slice(request.body_bytes().unwrap()).unwrap()
    };
    let bodies = [
        json(
            registry("З", from, to, recipient(document()))
                .unwrap()
                .request(),
        )["recipients"][0]
            .clone(),
        json(
            batch("reg-1", "З", from, recipient(document()))
                .unwrap()
                .request(),
        )["recipients"][0]
            .clone(),
        json(search(document()).unwrap().request()),
        json(contact(document()).unwrap().request()),
    ];
    for body in bodies {
        assert_eq!(body["documentType"], "ID_CARD");
        assert_eq!(body["documentNumber"], "000123456");
        assert_eq!(body.get("inn"), None);
    }

    let wrong = || PersonId::from(Inn::new("АБ123456"));
    for text in [
        refused(registry("З", from, to, recipient(wrong())), "АБ123456"),
        refused(batch("reg-1", "З", from, recipient(wrong())), "АБ123456"),
        refused(search(wrong()), "АБ123456"),
        refused(contact(wrong()), "АБ123456"),
    ] {
        for field in ["inn", "documentType", "documentNumber"] {
            assert!(text.contains(field), "{text}");
        }
    }
}

/// What exists may have been made under an odd id, by an older version too: a lookup takes
/// it, encoded. Only what cannot be sent is refused.
#[test]
fn a_lookup_takes_an_id_with_control_characters() {
    let path = |call: &ApiRequest| call.path_and_query().unwrap();
    let odd = "a\n\u{0}\u{85}/b?";
    // RFC 3986: the UTF-8 bytes as %XX, `/` and `?` of the id included.
    let encoded = "a%0A%00%C2%85%2Fb%3F";
    let reference = || ExternalReference::new(odd);
    for (call, sent) in [
        (
            calls::payment_state(&PaymentId::new(odd)).map(|c| path(c.request())),
            format!("/ext/v1/payment/{encoded}/state"),
        ),
        (
            calls::payment_state_by_reference(&reference()).map(|c| path(c.request())),
            format!("/ext/v1/payment/state?externalReference={encoded}"),
        ),
        (
            calls::statement_payment(&reference().into()).map(|c| path(c.request())),
            format!("/ext/v1/statement?externalReference={encoded}"),
        ),
        (
            calls::statement_payment(&PaymentId::new(odd).into()).map(|c| path(c.request())),
            format!("/ext/v1/statement?id={encoded}"),
        ),
        (
            calls::payslip_pdf(&Identification::new(odd), january()).map(|c| path(c.request())),
            format!("/ext/v1/payslips/pdf?identification={encoded}&period=2026-01"),
        ),
        (
            calls::search_salary_contacts(odd, Page::default()).map(|c| path(c.request())),
            format!("/ext/v1/salary-contacts/search?query={encoded}&limit=100&offset=0"),
        ),
    ] {
        assert_eq!(call.unwrap(), sent);
    }

    let json = |request: &ApiRequest| -> serde_json::Value {
        serde_json::from_slice(request.body_bytes().unwrap()).unwrap()
    };
    let finalize = calls::finalize_salary_registry(&RegistryReference::new(odd)).unwrap();
    assert_eq!(json(finalize.request())["registryReference"], odd);
    let delete = calls::delete_payslips(january(), &[Identification::new(odd)]).unwrap();
    assert_eq!(json(delete.request())["identifications"][0], odd);
    let search = calls::search_salary_registry_recipients(&RecipientSearch::new(
        RegistryReference::new(odd).into(),
        Document::new(DocumentType::IdCard, odd).series(odd).into(),
    ))
    .unwrap();
    let search = json(search.request());
    for field in ["registryReference", "documentNumber", "documentSeries"] {
        assert_eq!(search[field], odd, "{field}");
    }

    for blank in ["", " ", "\n"] {
        refused(calls::payment_state(&PaymentId::new(blank)), blank);
        let reference = || ExternalReference::new(blank);
        refused(calls::payment_state_by_reference(&reference()), blank);
        refused(calls::statement_payment(&reference().into()), blank);
        refused(
            calls::payslip_pdf(&Identification::new(blank), january()),
            blank,
        );
        refused(
            calls::finalize_salary_registry(&RegistryReference::new(blank)),
            blank,
        );
        refused(
            calls::search_salary_registry_recipients(&RecipientSearch::new(
                RegistryReference::new(blank).into(),
                Inn::new("3096889974").into(),
            )),
            blank,
        );
        refused(
            calls::delete_payslips(january(), &[Identification::new(blank)]),
            blank,
        );
    }
    // A dot segment would change the path.
    for dots in [".", ".."] {
        let call = calls::payment_state(&PaymentId::new(dots)).unwrap();
        assert!(matches!(
            call.request().path_and_query(),
            Err(Error::InvalidRequest(_))
        ));
    }
}

#[test]
fn control_characters_are_refused() {
    for control in ['\0', '\u{1}', '\n', '\r', '\t', '\u{7f}', '\u{85}'] {
        let odd = format!("Секрет{control}1");
        let odd = odd.as_str();
        let good = || pay_to("21133352", "ТОВ Приклад");
        refused(pay(&pay_to("21133352", odd)), odd);
        refused(pay(&pay_to(odd, "ТОВ Приклад")), odd);
        let purpose = pay(&PaymentRequest::new(
            Iban::new(SENDER),
            PaymentReceiver::new(Iban::new(RECEIVER), "21133352", "ТОВ Приклад"),
            odd,
            hryvnia(),
        ));
        if matches!(control, '\n' | '\r' | '\t') {
            taken(purpose, odd);
        } else {
            refused(purpose, odd);
        }
        refused(pay(&good().pay_code(format!("1{control}2"))), odd);
        refused(
            pay(&good().external_reference(ExternalReference::new(odd))),
            odd,
        );
        for payer in [
            UltimateDebit::new(odd, "Петренко Петро"),
            UltimateDebit::new("3096889974", odd),
        ] {
            refused(pay(&good().ultimate_debit(payer)), odd);
        }

        let person = || Inn::new("3096889974").into();
        let document = || Document::new(DocumentType::OldPassport, "123456");
        for contact in [
            NewSalaryContact::new(person())
                .last_name(odd)
                .first_name("Петро"),
            NewSalaryContact::new(person())
                .last_name("Петренко")
                .first_name(odd),
            NewSalaryContact::new(person())
                .last_name("Петренко")
                .first_name("Петро")
                .middle_name(odd),
            NewSalaryContact::new(person())
                .last_name("Петренко")
                .first_name("Петро")
                .pan(CardNumber::new(odd)),
            NewSalaryContact::new(document().series(odd).into())
                .last_name("Петренко")
                .first_name("Петро"),
            NewSalaryContact::new(Document::new(DocumentType::IdCard, odd).into())
                .last_name("Петренко")
                .first_name("Петро"),
        ] {
            refused(calls::create_salary_contact(&contact), odd);
        }

        let (from, to) = (date(2026, 1, 1), date(2026, 1, 31));
        let person = || row(Inn::new("3096889974"));
        refused(registry(odd, from, to, person()), odd);
        refused(registry("З", from, to, person().full_name(odd)), odd);
        refused(
            registry("З", from, to, person().additional_purpose(odd)),
            odd,
        );
        refused(batch(odd, "З", from, person()), odd);
        refused(batch("reg-1", odd, from, person()), odd);

        let payslip = |id: &str, line: PayslipAttribute| {
            calls::upload_payslips(&PayslipBatch::new(
                Period::new(2026, 1).unwrap(),
                vec![PayslipEmployee::new(Identification::new(id), vec![line])],
            ))
        };
        refused(
            payslip(odd, PayslipAttribute::new("Премія", 1).value("1")),
            odd,
        );
        // The lines are "довільні": each text of them may have line breaks and tabs.
        for line in [
            PayslipAttribute::new(odd, 1).value("1"),
            PayslipAttribute::new("Премія", 1).value("1").suffix(odd),
            PayslipAttribute::new("Премія", 1).value(odd),
        ] {
            if matches!(control, '\n' | '\r' | '\t') {
                taken(payslip("1", line), odd);
            } else {
                refused(payslip("1", line), odd);
            }
        }
    }
}

/// The spec's dates are `YYYY-MM-DD`, and there is no year 0; the same years as a
/// payslip's `Period`.
#[test]
fn a_year_out_of_range_is_refused() {
    let end = date(2026, 1, 31);
    let person = || row(Inn::new("3096889974"));
    let iban = Iban::new(SENDER);
    for year in [0, -1, -9999] {
        let from = date(year, 1, 1);
        refused(registry("З", from, end, person()), "Петренко");
        refused(batch("reg-1", "З", from, person()), "Петренко");
        refused(calls::account_balances(&iban, from, end), SENDER);
    }
    for (from, to) in [(date(1, 1, 1), end), (end, date(9999, 12, 31))] {
        taken(registry("З", from, to, person()), "");
        taken(calls::account_balances(&iban, from, to), "");
    }
}

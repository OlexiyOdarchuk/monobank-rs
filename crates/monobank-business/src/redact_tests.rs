//! `Debug` of the types this audit changed: fake values in, none of them out.

use core::fmt;

use jiff::civil::date;
use monobank_types::{Currency, Money};

use crate::prelude::*;
use crate::salary::{
    NewSalaryContact, RecipientSearch, RecipientSearchResult, RegistryReference, RegistryTypeAlias,
    SalaryRecipient, SalaryRegistryBatch, SalaryRegistryRequest,
};
use crate::{CardNumber, Iban, Inn};

/// Fake personal data: a test card number, an IBAN, a name, a tax number.
const CARD: &str = "4111111111111111";
const BIN: &str = "411111";
const IBAN: &str = "UA213223130000026007233566001";
const NAME: &str = "Шевченко Тарас";
const INN: &str = "3456789012";

/// Checks that none of `hidden` is in `{:?}` or `{:#?}` of `value`, and all of `shown`
/// are in `{:?}`.
fn check<T: fmt::Debug>(value: &T, hidden: &[&str], shown: &[&str]) {
    let debug = format!("{value:?}");
    let pretty = format!("{value:#?}");
    for text in hidden {
        assert!(!debug.contains(text), "{text} in {debug}");
        assert!(!pretty.contains(text), "{text} in {pretty}");
    }
    for text in shown {
        assert!(debug.contains(text), "{text} not in {debug}");
    }
}

fn recipient() -> SalaryRecipient {
    SalaryRecipient::new(
        Inn::new(INN).into(),
        Iban::new(IBAN),
        Money::new(3_000_000, Currency::UAH),
    )
    .full_name(NAME)
}

#[test]
fn card_numbers_are_hidden_entirely() {
    check(
        &CardNumber::new(CARD),
        &[CARD, BIN, "1111"],
        &["CardNumber(***)"],
    );
    let contact = NewSalaryContact::new(Inn::new(INN).into())
        .last_name(NAME)
        .first_name("Тарас")
        .iban(Iban::new(IBAN))
        .pan(CardNumber::new(CARD));
    check(
        &contact,
        &[CARD, BIN, "1111", NAME, INN, IBAN],
        &["CardNumber(***)", "UA***6001"],
    );
    // No name of a private type.
    assert!(!format!("{contact:?}").contains("Identity"), "{contact:?}");
}

#[test]
fn salary_registries_hide_their_names() {
    let registry = SalaryRegistryRequest::new(
        format!("Премія {NAME}"),
        Iban::new(IBAN),
        RegistryTypeAlias::new("salary"),
        date(2026, 12, 1),
        date(2026, 12, 31),
        vec![recipient()],
    );
    check(
        &registry,
        &[NAME, "Тарас", "Премія", INN, IBAN, "3000000"],
        &["registry_name: ***", "salary", "UA***6001", "2026-12-01"],
    );
    let batch = SalaryRegistryBatch::new(
        RegistryReference::new("reg-ref-1"),
        Iban::new(IBAN),
        RegistryTypeAlias::new("salary"),
        date(2026, 12, 1),
        date(2026, 12, 31),
        vec![recipient()],
    )
    .name(format!("Премія {NAME}"));
    check(
        &batch,
        &[NAME, "Тарас", "Премія", INN, IBAN],
        &["reg-ref-1", "registry_name: Some(***)"],
    );
}

#[test]
fn a_recipient_search_shows_nothing() {
    let search = RecipientSearch::new(
        RegistryReference::new("salary-acme").into(),
        Inn::new(INN).into(),
    );
    assert_eq!(format!("{search:?}"), "***");
}

#[test]
fn a_recipient_search_result_shows_the_state_and_how_many_rows() {
    let result: RecipientSearchResult = serde_json::from_str(
        r#"{"registryId":"0191f1e2-registry","registryReference":"salary-acme",
        "registryState":"DONE","recipients":[{"status":"DONE","fullName":"Шевченко Тарас"},
        {"status":"FAILED"}]}"#,
    )
    .unwrap();
    assert_eq!(
        format!("{result:?}"),
        "RecipientSearchResult { registry_state: Done, recipients: 2 }"
    );
}

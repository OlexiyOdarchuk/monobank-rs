//! Every JSON field name the crate's models read is in the vocabulary of undocumented
//! behaviour reports: a name only Rust has would make each report on that body fail
//! validation, so it would never be sent.

#[test]
fn every_field_name_the_models_read_is_in_the_report_vocabulary() {
    let mut outside = Vec::new();
    macro_rules! check {
        ($($model:ty),* $(,)?) => {
            $(for name in monobank_core::report::__names_outside_vocabulary::<$model>() {
                outside.push(format!("{}: {name}", stringify!($model)));
            })*
        };
    }
    check!(
        crate::account::Balance,
        crate::account::AccountDetails,
        crate::account::AccountSummary,
        crate::account::Balances,
        crate::account::Party,
        crate::account::CardTransaction,
        crate::account::Transaction,
        crate::account::ReportLinks,
        crate::account::AccountReport,
        crate::account::TransactionsPage,
        crate::account::AccountsBody,
        crate::certificate::CreatedBody,
        crate::certificate::CertificateStatus,
        crate::common::Amount,
        crate::common::Href,
        crate::common::ClientMessage,
        crate::consent::AccountReference,
        crate::consent::AccountRights,
        crate::consent::AccountAccess,
        crate::consent::ConsentLinks,
        crate::consent::CreatedConsent,
        crate::consent::AuthorisationLinks,
        crate::consent::Authorisation,
        crate::consent::Consent,
        crate::consent::StatusBody,
        crate::payment::Creditor,
        crate::payment::PaymentCreditor,
        crate::payment::PaymentLinks,
        crate::payment::CreatedPayment,
        crate::payment::Payment,
        crate::payment::StatusBody,
        crate::payment::AuthorisationsBody,
        crate::payment::ScaStatusBody,
    );
    assert!(
        outside.is_empty(),
        "add these to edge/report/fields.json and its crate copy \
         (scripts/report-vocab.py): {outside:#?}"
    );
}

/// Every model at the top level that derives `Deserialize` is walked above, or left out
/// there with its reason in a comment ("Not `path::Name`: ...").
#[test]
fn every_derived_model_is_walked_or_left_out_with_a_reason() {
    let listed = include_str!("report_names_tests.rs");
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let missing: Vec<String> = monobank_core::report::__deserialize_models_in(&src)
        .into_iter()
        .filter(|name| {
            ![",", "<", "`"]
                .iter()
                .any(|end| listed.contains(&format!("::{name}{end}")))
        })
        .collect();
    assert!(
        missing.is_empty(),
        "walk these in report_names_tests.rs, or say why not: {missing:#?}"
    );
}

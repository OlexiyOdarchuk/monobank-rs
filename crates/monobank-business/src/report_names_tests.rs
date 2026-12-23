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
        crate::accounts::Account,
        crate::accounts::DailyBalance,
        crate::payments::PreparedPayment,
        crate::payments::PaymentStatus,
        crate::payslips::FailedEmployee,
        crate::payslips::BatchStats,
        crate::payslips::OverallStats,
        crate::payslips::PayslipUpload,
        crate::payslips::PayslipImport,
        crate::payslips::PayslipsSent,
        crate::salary::SalaryContact,
        crate::salary::SalaryContactPage,
        crate::salary::SalaryRegistryCreated,
        crate::salary::SalaryRegistryStatus,
        crate::salary::SalaryRegistryType,
        crate::salary::SalaryRegistryBatchAccepted,
        crate::salary::RecipientError,
        crate::salary::RegistryRecipient,
        crate::salary::RecipientSearchResult,
        crate::statement::StatementUltimateDebit,
        crate::statement::StatementItem,
        crate::webhook::unparsed::AmountEnvelope,
        crate::webhook::unparsed::Amount,
        crate::webhook::unparsed::Strings,
        crate::webhook::unparsed::StringFields,
    );
    assert!(
        outside.is_empty(),
        "add these to edge/report/fields.json and its crate copy \
         (scripts/report-vocab.py): {outside:#?}"
    );
}

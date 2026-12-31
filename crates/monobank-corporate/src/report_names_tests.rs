//! Every JSON field name the crate's models read is in the vocabulary of undocumented
//! behaviour reports: a name only Rust has would make each report on that body fail
//! validation, so it would never be sent.

#[test]
// Not `crate::grants::GrantsAnswer`: its rows are unread; `GrantsShape` names them.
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
        crate::access::AccessRequestCreated,
        crate::access::Grant,
        crate::client_info::ClientInfo,
        crate::client_info::MonoIdInfo,
        crate::grants::GrantsPage,
        crate::grants::GrantsShape,
        crate::grants::GrantInfo,
        crate::client_info::Account,
        crate::client_info::ManagedClient,
        crate::company::StatusOnly,
        crate::company::RegistrationState,
        crate::company::Settings,
        crate::company::CompanyInfo,
        crate::company::PermissionRequest,
        crate::company::RenameRequest,
        crate::company::GrantRevoked,
        crate::signature::SignatureCreated,
        crate::signature::SignatureStatus,
        crate::signature::SignedDocument,
        crate::signature::Signer,
    );
    assert!(
        outside.is_empty(),
        "add these to edge/report/fields.json and its crate copy \
         (scripts/report-vocab.py): {outside:#?}"
    );
}

/// Unknown values of these two fields are reported without the value.
#[test]
fn unknown_gender_and_document_type_are_reported_without_the_value() {
    let body = br#"{"gender":"future","documentType":"future"}"#;
    let mut found = monobank_core::report::__misread_by::<crate::MonoIdInfo>(body);
    found.sort_unstable();
    assert_eq!(
        found,
        [
            "unknown value, not shown: documentType",
            "unknown value, not shown: gender"
        ]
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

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
        crate::client_info::ClientInfo,
        crate::client_info::Account,
        crate::client_info::Jar,
        crate::client_info::ManagedClient,
        crate::jar::Jar,
        crate::jar::JarPage,
        crate::jar::JarPageWire,
        crate::jar::ErrorProbe,
        crate::payment::CreatedPayment,
        crate::payment::Payer,
        crate::payment::ReceiverInfo,
        crate::payment::StatusReceiver,
        crate::payment::PaymentLeg,
        crate::payment::PaymentStatus,
        crate::rates::Rate,
        crate::rates::Rates,
        // Not `webhook::relay::api::state::StateFile`: the relay's own file on disk, not a
        // body from the bank, so no report is made of it.
        // Not `server_key::ServerKey`: its key takes no candidate value, and as the root
        // and a leaf it hides nothing.
        crate::statement::StatementItem,
        crate::webhook::event::StatementEvent,
        crate::webhook::receiver::Delivered,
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

//! Every JSON field name the crate's models read is in the vocabulary of undocumented
//! behaviour reports: a name only Rust has would make each report on that body fail
//! validation, so it would never be sent.

#[test]
#[allow(deprecated)] // the deprecated models are still read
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
        // The wrappers, with a leaf inside: their own names are what is checked.
        crate::answer::ListBody<bool>,
        crate::monopay::ResultBody<bool>,
        crate::invoice::CreatedInvoice,
        crate::invoice::PaymentInfo,
        crate::invoice::CancelOperation,
        crate::invoice::WalletData,
        crate::invoice::TipsInfo,
        crate::invoice::Invoice,
        crate::invoice::CancelResult,
        crate::invoice::FinalizeResult,
        crate::invoice::PaymentResult,
        crate::invoice::Receipt,
        crate::invoice::FiscalCheck,
        crate::invoice::FiscalChecks,
        crate::merchant::MerchantDetails,
        crate::merchant::MerchantPubKey,
        crate::merchant::StatementRefund,
        crate::merchant::StatementSplit,
        crate::merchant::StatementItem,
        crate::merchant::Submerchant,
        crate::merchant::Employee,
        crate::monopay::MonopayKey,
        crate::monopay::ImportResult,
        crate::pos::PosCancelResult,
        crate::pos::PosRefund,
        crate::qr::QrCashDesk,
        crate::qr::QrDetails,
        crate::split::SplitReceiver,
        crate::split::SplitReceiverDetails,
        crate::subscription::CreatedSubscription,
        crate::subscription::SubscriptionSummary,
        crate::subscription::SubscriptionWalletData,
        crate::subscription::Subscription,
        crate::subscription::Pagination,
        crate::subscription::SubscriptionPayment,
        crate::subscription::SubscriptionPayments,
        crate::subscription::SubscriptionListItem,
        crate::subscription::SubscriptionList,
        crate::t2p::T2pTerminal,
        crate::t2p::T2pPayment,
        crate::wallet::WalletCard,
        crate::wallet::WalletBody,
        // Not `webhook::key::PubKeyAnswer`: its one field is a PEM key, which no
        // candidate value is, and there is nothing after or inside it to walk.
        // Not `subscription::SubscriptionPaymentsBody`, `subscription::SubscriptionListBody`:
        // the two pages above are read through them.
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

/// The crate's own wrappers of an answer (`{"list": [...]}`, `{"result": ...}`,
/// `{"checks": [...]}`) read the whole of the spec's example: the tests in `tests/` can
/// only reach the public models inside them.
#[test]
fn the_answer_wrappers_read_the_whole_spec_examples() {
    use monobank_core::report::__misread_by;
    let import = br#"{"result":{"keyId":"28F91hHGtzoSFJ"}}"#;
    let keys = br#"{"result":[{"keyId":"28F91hHGtzoSFJ","keyValue":"LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0K...","keyName":"my_key","expiresAt":"2026-02-02T15:04:05+03:00"}]}"#;
    let qr = br#"{"list":[{"shortQrId":"OBJE","qrId":"XJ_DiM4rTd5V","amountType":"merchant","pageUrl":"https://pay.mbnk.biz/XJ_DiM4rTd5V"}]}"#;
    let checks = br#"{"checks":[{"id":"a2fd4aef-cdb8-4e25-9b36-b6d4672c554d","type":"sale","status":"done","statusDescription":"","taxUrl":"https://cabinet.tax.gov.ua/cashregs/check","file":"CJFV...","fiscalizationSource":"monopay","splitReceiverId":"a1b2c3d4"}]}"#;
    let misread = [
        __misread_by::<crate::monopay::ResultBody<crate::monopay::ImportResult>>(import),
        __misread_by::<crate::monopay::ResultBody<Option<Vec<crate::monopay::MonopayKey>>>>(keys),
        __misread_by::<crate::answer::ListBody<crate::qr::QrCashDesk>>(qr),
        __misread_by::<crate::invoice::FiscalChecks>(checks),
    ];
    assert!(misread.iter().all(Vec::is_empty), "{misread:?}");
    // The check sees a key the wrapper skips.
    assert_eq!(
        __misread_by::<crate::answer::ListBody<crate::qr::QrCashDesk>>(br#"{"list":[],"total":1}"#),
        ["new field: ?"]
    );
}

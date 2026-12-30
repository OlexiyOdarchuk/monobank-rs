//! How answers are read where the bank may send something other than the spec's form.

#![allow(clippy::indexing_slicing, reason = "test code")]

use monobank_corporate::signature::SignatureStatus;
use monobank_corporate::{ClientInfo, GrantsPage, Settings};
use serde_json::{Value, json};

fn read<T: serde::de::DeserializeOwned>(body: &Value) -> T {
    serde_json::from_value(body.clone()).unwrap_or_else(|e| panic!("{e}: {body}"))
}

fn fails<T: serde::de::DeserializeOwned>(body: &Value) -> bool {
    serde_json::from_value::<T>(body.clone()).is_err()
}

/// The rule: `null` in a list or a text reads as if the field were missing.
fn null_reads_as_missing<T>(base: &Value, path: &str)
where
    T: serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let (parent, field) = path.rsplit_once('/').unwrap();
    let mut with_null = base.clone();
    with_null.pointer_mut(parent).unwrap()[field] = Value::Null;
    let mut without = base.clone();
    let object = without.pointer_mut(parent).unwrap();
    object.as_object_mut().unwrap().remove(field);
    assert_eq!(read::<T>(&with_null), read::<T>(&without), "{path}");
}

fn client_info() -> Value {
    let account = json!({"id": "a", "type": "black", "currencyCode": 980, "maskedPan": []});
    json!({
        "clientId": "c", "name": "n", "permissions": "psf", "accounts": [account], "jars": [],
        "managedClients": [{"clientId": "m", "name": "n", "accounts": [account]}],
    })
}

#[test]
fn null_lists_and_texts_of_client_info_read_as_missing() {
    for path in [
        "/name",
        "/permissions",
        "/accounts",
        "/jars",
        "/managedClients",
        "/accounts/0/maskedPan",
        "/managedClients/0/name",
        "/managedClients/0/accounts",
    ] {
        null_reads_as_missing::<ClientInfo>(&client_info(), path);
    }
    let mut body = client_info();
    body["accounts"][0]["maskedPan"] = json!([null, "537541******1234"]);
    assert_eq!(read::<ClientInfo>(&body).accounts[0].masked_pan.len(), 1);
}

#[test]
fn null_ids_and_amounts_stay_errors() {
    for path in [
        "/accounts/0/id",
        "/accounts/0/currencyCode",
        "/managedClients/0/clientId",
    ] {
        let mut body = client_info();
        *body.pointer_mut(path).unwrap() = Value::Null;
        assert!(fails::<ClientInfo>(&body), "{path}");
    }
}

#[test]
fn null_lists_and_texts_of_settings_read_as_missing() {
    let settings = json!({
        "id": "k", "name": "n", "permission": "psf", "pubkey": "04", "logo": "x",
        "permissionRequest": {"id": "p", "requested": "p", "granted": "p"},
        "renameRequest": {"id": "r", "name": "n"},
    });
    for path in [
        "/logo",
        "/permissionRequest/requested",
        "/permissionRequest/granted",
        "/renameRequest/name",
    ] {
        null_reads_as_missing::<Settings>(&settings, path);
    }
}

#[test]
fn null_lists_of_a_signing_status_read_as_missing() {
    let status = json!({"requestId": "r", "documents": [
        {"name": "n", "hash": "h", "type": "pdf", "status": "pending", "signers": []},
    ]});
    for path in ["/documents", "/documents/0/signers"] {
        null_reads_as_missing::<SignatureStatus>(&status, path);
    }
    // A missing document is not a signed one.
    let mut body = status.clone();
    body["documents"] = json!([null]);
    assert!(fails::<SignatureStatus>(&body));
}

#[test]
fn a_null_send_id_of_a_grant_is_left_out() {
    let page: GrantsPage = read(&json!({"grants": [{"sendIds": ["jar/a", null]}]}));
    assert_eq!(page.grants[0].send_ids.len(), 1);
    let page: GrantsPage = read(&json!({"grants": [{"sendIds": null}]}));
    assert!(page.grants[0].send_ids.is_empty());
}

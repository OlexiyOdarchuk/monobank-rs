//! Calls to the real API, run by hand: `cargo test -p monobank-corporate --test live --
//! --ignored`. There is no test environment. `MONO_CORP_KEY_PEM_PATH` is the path of an
//! approved company key; `MONO_CORP_REQUEST_ID` the id of an access a client granted to
//! it. A test passes without calling the bank when they are not set. Only reads; nothing
//! personal is printed.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use monobank_corporate::{AuthStatus, Client, CorporateKey, RequestId};

fn client() -> Option<Client> {
    let Ok(path) = std::env::var("MONO_CORP_KEY_PEM_PATH") else {
        eprintln!("MONO_CORP_KEY_PEM_PATH is not set");
        return None;
    };
    Some(Client::new(CorporateKey::from_pem_file(path).unwrap()))
}

fn request_id() -> Option<RequestId> {
    let id = std::env::var("MONO_CORP_REQUEST_ID").ok();
    if id.is_none() {
        eprintln!("MONO_CORP_REQUEST_ID is not set");
    }
    id.map(RequestId::new)
}

#[tokio::test]
#[ignore = "calls the bank; reads MONO_CORP_KEY_PEM_PATH"]
async fn live_settings() {
    let Some(client) = client() else { return };
    let settings = client.settings().await.unwrap();
    assert_eq!(settings.id, *client.key().key_id());
}

#[tokio::test]
#[ignore = "calls the bank; reads MONO_CORP_KEY_PEM_PATH"]
async fn live_registration_status() {
    let Some(client) = client() else { return };
    let state = client.registration_status().await.unwrap();
    eprintln!("{:?}", state.status);
}

#[tokio::test]
#[ignore = "calls the bank; reads MONO_CORP_KEY_PEM_PATH and MONO_CORP_REQUEST_ID"]
async fn live_access_and_client_info() {
    let (Some(client), Some(id)) = (client(), request_id()) else {
        return;
    };
    if let AuthStatus::Granted(_) = client.access_status(&id).await.unwrap() {
        let info = client.client_info(&id).await.unwrap();
        eprintln!("{} accounts, {} jars", info.accounts.len(), info.jars.len());
    }
}

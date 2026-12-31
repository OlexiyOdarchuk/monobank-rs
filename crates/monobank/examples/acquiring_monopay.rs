//! The keys of the monopay button: import your public key, list and delete keys, and
//! sign the order of the button on your server. The example of the documentation page
//! `guides/acquiring/monopay-button`.
//!
//! ```sh
//! # A key pair: the private half stays on your server.
//! openssl ecparam -name prime256v1 -genkey -noout -out monopay-private.pem
//! openssl ec -in monopay-private.pem -pubout -out monopay-public.pem
//!
//! export MONO_ACQUIRING_TEST_TOKEN=...   # a test token from https://api.monobank.ua/
//! cargo run -p monobank --features acquiring --example acquiring_monopay -- import "$(base64 -w0 monopay-public.pem)" shop-2027
//! cargo run -p monobank --features acquiring --example acquiring_monopay -- list
//! cargo run -p monobank --features acquiring --example acquiring_monopay -- sign monopay-private.pem <keyId> 5000
//! cargo run -p monobank --features acquiring --example acquiring_monopay -- delete <keyId>
//! ```
//!
//! `import` imports the public key for a year and prints its `keyId`. The key calls
//! work with a test token (the bank's pages say so), and the program reads no other
//! token: `delete` on the shop's token would remove a key the live button signs with.
//! For the shop, make the same calls with a client of its token. `sign` needs no
//! token and sends nothing: it prints what the page passes to `window.MonoPay.init` for
//! an order of that many kopiykas. The bank's docs say the button is in beta, and the
//! signature has not been checked against the live bank yet.

use std::error::Error;

use jiff::SignedDuration;
use monobank::acquiring::monopay::{
    MonopayKey, MonopayKeyId, MonopayKeyImport, MonopaySignedOrder, MonopaySigningKey,
};
use monobank::acquiring::{Client, Mode, Timestamp};

const TOKEN_VAR: &str = "MONO_ACQUIRING_TEST_TOKEN";
/// How long before its end a key is worth replacing.
const WARN_BEFORE: SignedDuration = SignedDuration::from_hours(30 * 24);

// region: attention
/// Why a key needs looking at, if it does: it has expired, expires soon, or its expiry
/// cannot be read. A key without an expiry needs nothing.
fn needs_attention(key: &MonopayKey, now: Timestamp) -> Option<&'static str> {
    key.expires_at.as_ref()?;
    let Some(end) = key.expires_at_timestamp() else {
        return Some("its expiry cannot be read");
    };
    if end <= now {
        Some("expired: import a new key")
    } else if end.duration_since(now) <= WARN_BEFORE {
        Some("expires within 30 days: import the next key now")
    } else {
        None
    }
}
// endregion

// region: order
/// The order for the button: the fields of an invoice, from your own data and never
/// from the browser. Written compact, as `JSON.stringify` writes it.
fn order_payload(amount: i64, reference: &str) -> Result<String, serde_json::Error> {
    serde_json::to_string(&serde_json::json!({
        "amount": amount,
        "ccy": 980,
        "merchantPaymInfo": { "reference": reference },
    }))
}

/// What the page passes to `window.MonoPay.init`: the signed order with the `keyId`.
fn init_config(signed: &MonopaySignedOrder, key: &MonopayKeyId) -> serde_json::Value {
    serde_json::json!({
        "keyId": key.as_str(),
        "signature": signed.signature,
        "requestId": signed.request_id.as_str(),
        "payloadBase64": signed.payload_base64,
    })
}
// endregion

// region: request_id
/// A new request id for every order (the docs give it 10 minutes): a random UUID.
fn request_id(bytes: [u8; 16]) -> String {
    // The version (4) in the high half of byte 6, the variant (`10`) on top of byte 8.
    let number = u128::from_be_bytes(bytes);
    let number = (number & !(0xf << 76)) | (0x4 << 76);
    let number = (number & !(0x3 << 62)) | (0x2 << 62);
    let hex = format!("{number:032x}");
    let mut text = String::with_capacity(36);
    for (at, digit) in hex.chars().enumerate() {
        if matches!(at, 8 | 12 | 16 | 20) {
            text.push('-');
        }
        text.push(digit);
    }
    text
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [command, pem, key, amount] = args.as_slice()
        && command == "sign"
    {
        return sign(pem, &MonopayKeyId::new(key.as_str()), amount.parse()?);
    }
    let token = std::env::var(TOKEN_VAR)
        .map_err(|_| format!("set {TOKEN_VAR} to a test token from api.monobank.ua"))?;
    let client = Client::builder(token).mode(Mode::Test).build()?;
    match args.as_slice() {
        [command, public, name] if command == "import" => {
            // region: import
            let import = MonopayKeyImport::new(public.as_str())
                .name(name.as_str())
                .expires_at(Timestamp::now() + SignedDuration::from_hours(365 * 24));
            // Sent once: a repeat after a lost answer could import the key twice.
            let id = client.monopay_import_key(&import).await?;
            println!("keyId {id}");
            // endregion
        }
        [command] if command == "list" => {
            // region: list
            let now = Timestamp::now();
            for key in client.monopay_keys().await? {
                let name = key.key_name.as_deref().unwrap_or("no name");
                let state = needs_attention(&key, now).unwrap_or("fine");
                println!("{} {name}: {state}", key.key_id);
            }
            // endregion
        }
        [command, key] if command == "delete" => {
            client.monopay_delete_key(&MonopayKeyId::new(key.as_str())).await?;
            println!("deleted");
        }
        _ => return Err("usage: acquiring_monopay import <base64 PEM> <name> | list | delete <keyId> | sign <private.pem> <keyId> <kopiykas>".into()),
    }
    Ok(())
}

fn sign(pem: &str, key: &MonopayKeyId, amount: i64) -> Result<(), Box<dyn Error>> {
    // region: sign
    // Read once when the server starts; `Debug` shows nothing of it.
    let signing_key = MonopaySigningKey::from_pem_file(pem)?;
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes)?;
    let id = request_id(bytes);
    // Your reference, new for every attempt; here made from the request id.
    let order = id.split('-').next().unwrap_or_default();
    let payload = order_payload(amount, &format!("order-{order}"))?;
    let signed = signing_key.sign_order(id.as_str(), &payload)?;
    println!("{}", init_config(&signed, key));
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The published test key of RFC 6979 (A.2.5); never sign real orders with it.
    const TEST_KEY: &str = "-----BEGIN EC PRIVATE KEY-----
MHcCAQEEIMmvqdhFunUWa1whV2ex1pNOUMPbNuibEnuKYisSD2choAoGCCqGSM49
AwEHoUQDQgAEYP7UuiVanTHJYet0xjVtaMBJuJI7Yfps5mliLmDyn7Z5A/4QCLi8
maQa6elWKLxk8vGyDC1+n1F3o8KU1EYimQ==
-----END EC PRIVATE KEY-----";

    fn key(expires_at: Option<&str>) -> MonopayKey {
        serde_json::from_value(serde_json::json!({
            "keyId": "28F91hHGtzoSFJ", "keyName": "my_key", "expiresAt": expires_at,
        }))
        .unwrap()
    }

    fn now() -> Timestamp {
        "2026-12-24T12:00:00Z".parse().unwrap()
    }

    #[test]
    fn a_key_needs_attention_when_expired_soon_to_expire_or_unreadable() {
        assert_eq!(
            needs_attention(&key(Some("2027-06-01T00:00:00Z")), now()),
            None
        );
        assert_eq!(needs_attention(&key(None), now()), None);
        assert!(needs_attention(&key(Some("2027-01-10T00:00:00+02:00")), now()).is_some());
        assert!(needs_attention(&key(Some("2026-12-01T00:00:00Z")), now()).is_some());
        assert!(needs_attention(&key(Some("2027-06-01")), now()).is_some());
        // Exactly 30 days left is within the warning; a second more is not.
        assert!(needs_attention(&key(Some("2027-01-23T12:00:00Z")), now()).is_some());
        assert_eq!(
            needs_attention(&key(Some("2027-01-23T12:00:01Z")), now()),
            None
        );
        assert_ne!(
            needs_attention(&key(Some("2026-12-01T00:00:00Z")), now()),
            needs_attention(&key(Some("2027-01-10T00:00:00Z")), now()),
            "expired and expiring say different things"
        );
    }

    #[test]
    fn the_page_gets_the_signed_order_and_the_key_id() {
        let signing_key = MonopaySigningKey::from_pem(TEST_KEY).unwrap();
        let payload =
            serde_json::to_string(&serde_json::json!({"amount": 5000, "ccy": 980})).unwrap();
        let signed = signing_key
            .sign_order("unique_request_id_12345", &payload)
            .unwrap();
        let config = init_config(&signed, &MonopayKeyId::new("28F91hHGtzoSFJ"));
        assert_eq!(config["keyId"], "28F91hHGtzoSFJ");
        assert_eq!(config["requestId"], "unique_request_id_12345");
        // The base64 of the widget page's order `{"amount":5000,"ccy":980}`, and the
        // signature go-monobank-sdk's tests expect for it with this key and request id
        // (signing is deterministic, RFC 6979).
        assert_eq!(
            config["payloadBase64"],
            "eyJhbW91bnQiOjUwMDAsImNjeSI6OTgwfQ=="
        );
        assert_eq!(
            config["signature"],
            "MEUCIAyWGt/9UWn7iNeVIOPJzfayN01hg17E/d2zMB/i0qSWAiEAn5DVE+4HdNLyN2+9riN+Df5Wqn0Ulsj1+cwy0e7tR7g="
        );
        assert_eq!(config.as_object().unwrap().len(), 4);
    }

    #[test]
    fn the_order_is_compact_json_with_the_amount_from_the_server() {
        assert_eq!(
            order_payload(5000, "order-1").unwrap(),
            r#"{"amount":5000,"ccy":980,"merchantPaymInfo":{"reference":"order-1"}}"#
        );
    }

    #[test]
    fn a_request_id_is_a_version_4_uuid() {
        assert_eq!(request_id([0; 16]), "00000000-0000-4000-8000-000000000000");
        assert_eq!(
            request_id([0xff; 16]),
            "ffffffff-ffff-4fff-bfff-ffffffffffff"
        );
        let id = request_id(*b"0123456789abcdef");
        assert_eq!(id, "30313233-3435-4637-b839-616263646566");
    }
}

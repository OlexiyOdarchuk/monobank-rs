//! Keys that sign the requests of the monopay button (the JavaScript widget).
//!
//! You make an ECDSA P-256 key pair, keep the private key on your backend to sign the
//! widget's order data, and import the public key here. These are your keys; the
//! bank's key that signs webhooks is [`Client::pubkey`].
//!
//! [`MonopaySigningKey`] signs the order on your server; the page passes the result to
//! `window.MonoPay.init` with the `keyId` that [`Client::monopay_import_key`] returned.

use core::fmt;

use jiff::Timestamp;
use monobank_core::{ApiRequest, id_type};
use serde::{Deserialize, Serialize};

use crate::answer::{self, Object};
#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::empty;
use crate::common::instant;
use crate::common::require_id;
use crate::prelude::*;
use crate::redact::redact_opt;

mod sign;

pub use sign::{MonopayKeyError, MonopayRequestId, MonopaySignedOrder, MonopaySigningKey};

const IMPORT: &str = "/api/merchant/monopay/pubkey-import";
const DELETE: &str = "/api/merchant/monopay/pubkey-delete";
const LIST: &str = "/api/merchant/monopay/pubkey-list";

id_type! {
    /// The id of an imported monopay key (`keyId`).
    #[doc(alias = "keyId")]
    pub struct MonopayKeyId;
}

/// A public key to import: what [`Client::monopay_import_key`] sends.
///
/// ```
/// use monobank_acquiring::monopay::MonopayKeyImport;
///
/// // `base64 -i pubkey.pem`
/// let key = MonopayKeyImport::new("LS0tLS1CRUdJTiBQVUJMSUMgS0VZLS0tLS0K...").name("shop-2026");
/// # let _ = key;
/// ```
///
/// `Debug` shows only whether the key has a name: a name is free text.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use]
pub struct MonopayKeyImport {
    key_value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    key_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<Timestamp>,
}

impl fmt::Debug for MonopayKeyImport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonopayKeyImport")
            .field("key_value", &self.key_value)
            .field("key_name", &redact_opt(self.key_name.as_ref()))
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl MonopayKeyImport {
    /// The public key: the base64 of its PEM file (`keyValue`).
    pub fn new(key_value: impl Into<String>) -> Self {
        Self {
            key_value: key_value.into(),
            key_name: None,
            expires_at: None,
        }
    }

    /// Your name for the key (`keyName`).
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.key_name = Some(name.into());
        self
    }

    /// When the key stops working (`expiresAt`, RFC 3339 in UTC, whole seconds: a
    /// fraction of a second is dropped).
    pub fn expires_at(mut self, at: Timestamp) -> Self {
        // `from_second` of a valid timestamp's own seconds cannot fail; keep `at` if it
        // ever did.
        self.expires_at = Some(Timestamp::from_second(at.as_second()).unwrap_or(at));
        self
    }
}

/// An imported key, from [`Client::monopay_keys`]. `Debug` shows only whether it has a
/// name.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct MonopayKey {
    /// The key's id (`keyId`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub key_id: MonopayKeyId,
    /// The public key, base64 of PEM (`keyValue`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub key_value: Option<String>,
    /// Your name for it (`keyName`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub key_name: Option<String>,
    /// When it stops working (`expiresAt`), as the text the bank sends (the spec
    /// `v2412` calls it `date-time`; its example is `2026-02-02T15:04:05+03:00`). Read
    /// it with [`expires_at_timestamp`](Self::expires_at_timestamp).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub expires_at: Option<String>,
}

impl MonopayKey {
    /// [`expires_at`](Self::expires_at) as an instant, if it is a date-time with a UTC
    /// offset (RFC 3339, or the wider ISO 8601 forms jiff reads; a leap second reads as
    /// `:59`); `None` for anything else (a plain date included). The offset is applied:
    /// `15:04:05+03:00` is `12:04:05Z`.
    #[must_use]
    pub fn expires_at_timestamp(&self) -> Option<Timestamp> {
        instant(self.expires_at.as_deref())
    }
}

impl fmt::Debug for MonopayKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonopayKey")
            .field("key_id", &self.key_id)
            .field("key_value", &self.key_value)
            .field("key_name", &redact_opt(self.key_name.as_ref()))
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImportResult {
    #[serde(deserialize_with = "crate::answer::id")]
    key_id: MonopayKeyId,
}

#[derive(Deserialize)]
pub(crate) struct ResultBody<T> {
    result: T,
}

/// The list of keys, which must be there; `null` is an empty one.
#[derive(Deserialize)]
pub(crate) struct KeysBody {
    #[serde(deserialize_with = "crate::answer::null_as_default")]
    result: Vec<MonopayKey>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KeyIdBody<'a> {
    key_id: &'a MonopayKeyId,
}

monobank_core::endpoints! {
    pub(crate) mod calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;
    /// Imports a public key for the monopay button and returns its id.
    ///
    /// `POST /api/merchant/monopay/pubkey-import`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/monopay/post--api--merchant--monopay--pubkey-import).
    ///
    /// Not retried: a repeat after a lost answer could import the key twice.
    ///
    /// # Unknown outcome
    ///
    /// After [`Error::Transport`](crate::Error::Transport),
    /// [`Error::Decode`](crate::Error::Decode),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), or
    /// [`Error::Api`](crate::Error::Api) with a 3xx, 408, a 5xx or a 200 (an `errCode` in it),
    /// the key may have been imported: read the list ([`monopay_keys`](Client::monopay_keys))
    /// before you repeat the call. An id in the error
    /// ([`DecodeError::id`](crate::DecodeError::id), [`ApiError::id`](crate::ApiError::id))
    /// names the key.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST` (the key is wrong); 403
    ///   `FORBIDDEN`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the key is blank;
    ///   nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/monopay/pubkey-import")]
    pub fn monopay_import_key(&self, key: &MonopayKeyImport) -> MonopayKeyId {
        require_id(&key.key_value, "the key is empty")?;
        let api = ApiRequest::post(IMPORT).json(key)?.changes_state(
            "the key may have been imported: read the list of keys before you repeat the call",
        );
        answer::json(api)
            .with_answer_id("result.keyId")
            .map(|body: ResultBody<Object<ImportResult>>| body.result.0.key_id)
    }

    /// Deletes an imported key.
    ///
    /// `POST /api/merchant/monopay/pubkey-delete`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/monopay/post--api--merchant--monopay--pubkey-delete).
    ///
    /// Not retried, being a `POST`.
    ///
    /// # Unknown outcome
    ///
    /// After [`Error::Transport`](crate::Error::Transport),
    /// [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge), or
    /// [`Error::Api`](crate::Error::Api) with a 3xx, 408, a 5xx or a 200 (an `errCode` in it),
    /// the key may be deleted: read the list ([`monopay_keys`](Client::monopay_keys)).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `key` is blank;
    ///   nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/monopay/pubkey-delete")]
    pub fn monopay_delete_key(&self, key: &MonopayKeyId) -> () {
        require_id(key.as_str(), "the key id is empty")?;
        let api = ApiRequest::post(DELETE).json(&KeyIdBody { key_id: key })?;
        empty(
            api,
            "the key may be deleted: read the list of keys before you repeat the call",
        )
    }

    /// The imported keys.
    ///
    /// `GET /api/merchant/monopay/pubkey-list`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/monopay/get--api--merchant--monopay--pubkey-list).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 403 `FORBIDDEN`; 429 `TMR`; 500
    ///   `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the token cannot be
    ///   sent; nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/monopay/pubkey-list")]
    pub fn monopay_keys(&self) -> Vec<MonopayKey> {
        answer::with_list::<KeysBody, MonopayKey>(ApiRequest::get(LIST), "result")
            .map(|body| body.result)
    }
}

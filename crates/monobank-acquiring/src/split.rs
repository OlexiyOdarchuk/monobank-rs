//! Split payments: one invoice paid out to several receivers, line by line of the
//! basket ([`BasketItem::split_receiver`](crate::order::BasketItem::split_receiver)).

use std::fmt;

use monobank_core::{ApiRequest, Result};
use serde::{Deserialize, Serialize};

use crate::client::{Client, require_id};
use crate::common::{Iban, ListBody, SplitReceiverId};
use crate::redact::redact_opt;

const LIST: &str = "/api/merchant/split-receiver/list";
const BY_ID: &str = "/api/merchant/split-receiver/get-by-id";

/// A split receiver, from [`Client::split_receivers`].
///
/// `Debug` hides the tax code and the name: a receiver may be a person.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SplitReceiver {
    /// The receiver's id (`id`).
    pub id: SplitReceiverId,
    /// Its ЄДРПОУ or tax number (`edrpou`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edrpou: Option<String>,
    /// Its name (`name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl fmt::Debug for SplitReceiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SplitReceiver")
            .field("id", &self.id)
            .field("edrpou", &redact_opt(self.edrpou.as_ref()))
            .field("name", &redact_opt(self.name.as_ref()))
            .finish()
    }
}

monobank_core::string_enum! {
    /// Whether a receiver can be paid (`status`).
    pub enum SplitReceiverStatus {
        /// Can be paid.
        Active = "active",
        /// Being set up.
        Processing = "processing",
        /// Not active.
        NotActive = "not_active",
        /// Blocked.
        Blocked = "blocked",
        /// Restricted.
        Restricted = "restricted",
    }
}

/// A split receiver in any status, from [`Client::split_receiver`].
///
/// `Debug` hides the tax code, the name and the IBAN.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SplitReceiverDetails {
    /// The receiver's id (`id`).
    pub id: SplitReceiverId,
    /// Its ЄДРПОУ or tax number (`edrpou`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edrpou: Option<String>,
    /// Its name, shortened by the bank to the first two words (`name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether it can be paid (`status`).
    pub status: SplitReceiverStatus,
    /// Its IBAN (`iban`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iban: Option<Iban>,
}

impl fmt::Debug for SplitReceiverDetails {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SplitReceiverDetails")
            .field("id", &self.id)
            .field("edrpou", &redact_opt(self.edrpou.as_ref()))
            .field("name", &redact_opt(self.name.as_ref()))
            .field("status", &self.status)
            .field("iban", &self.iban)
            .finish()
    }
}

impl Client {
    /// The receivers of split payments.
    ///
    /// `GET /api/merchant/split-receiver/list`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/split/get--api--merchant--split-receiver--list).
    ///
    /// Only for a merchant whose split scheme is set up. Retried after a temporary
    /// failure (it only reads).
    ///
    /// A client in [`Mode::Test`](crate::Mode::Test) refuses this call, as one call can
    /// switch split mode on for a test token for good; see [`Mode`](crate::Mode).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 429
    ///   `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the token cannot be
    ///   sent, or the client is in test mode and did not opt out with
    ///   [`allow_split_on_test_token`](crate::ClientBuilder::allow_split_on_test_token);
    ///   nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/split-receiver/list")]
    pub async fn split_receivers(&self) -> Result<Vec<SplitReceiver>> {
        self.guard_split("split_receivers")?;
        Ok(self
            .send::<ListBody<SplitReceiver>>(ApiRequest::get(LIST))
            .await?
            .list)
    }

    /// A split receiver in any status.
    ///
    /// `GET /api/merchant/split-receiver/get-by-id?splitReceiverId=...`.
    /// [Official docs](https://monobank.ua/api-docs/acquiring/methods/split/get--api--merchant--split-receiver--get-by-id).
    ///
    /// Retried after a temporary failure (it only reads).
    ///
    /// A client in [`Mode::Test`](crate::Mode::Test) refuses this call too, although
    /// only the list call and split invoices are reported to switch split mode on; see
    /// [`Mode`](crate::Mode).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 `BAD_REQUEST`; 403 `FORBIDDEN`; 404
    ///   `NOT_FOUND`; 429 `TMR`; 500 `INTERNAL_ERROR`.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `receiver` is blank,
    ///   or the client is in test mode and did not opt out with
    ///   [`allow_split_on_test_token`](crate::ClientBuilder::allow_split_on_test_token);
    ///   nothing was sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/api/merchant/split-receiver/get-by-id")]
    pub async fn split_receiver(&self, receiver: &SplitReceiverId) -> Result<SplitReceiverDetails> {
        self.guard_split("split_receiver")?;
        require_id(receiver.as_str(), "the split receiver id is empty")?;
        let api = ApiRequest::get(BY_ID).query("splitReceiverId", receiver.as_str());
        self.send(api).await
    }
}

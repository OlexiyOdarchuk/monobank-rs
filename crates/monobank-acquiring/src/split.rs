//! Split payments: one invoice paid out to several receivers, line by line of the
//! basket ([`BasketItem::split_receiver`](crate::order::BasketItem::split_receiver)).

use core::fmt;

use monobank_core::{ApiRequest, Call};
use serde::{Deserialize, Serialize};

use crate::answer;
#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::require_id;
use crate::common::{Iban, SplitReceiverId};
use crate::prelude::*;
use crate::redact::redact_opt;

pub(crate) const LIST: &str = "/api/merchant/split-receiver/list";
pub(crate) const BY_ID: &str = "/api/merchant/split-receiver/get-by-id";

/// A split receiver, from [`Client::split_receivers`].
///
/// `Debug` hides the tax code and the name: a receiver may be a person.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SplitReceiver {
    /// The receiver's id (`id`).
    #[serde(deserialize_with = "crate::answer::id")]
    pub id: SplitReceiverId,
    /// Its ЄДРПОУ or tax number (`edrpou`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub edrpou: Option<String>,
    /// Its name (`name`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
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
    #[serde(deserialize_with = "crate::answer::id")]
    pub id: SplitReceiverId,
    /// Its ЄДРПОУ or tax number (`edrpou`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub edrpou: Option<String>,
    /// Its name, shortened by the bank to the first two words (`name`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<String>,
    /// Whether it can be paid (`status`).
    #[serde(deserialize_with = "crate::answer::not_blank")]
    pub status: SplitReceiverStatus,
    /// Its IBAN (`iban`).
    #[serde(
        default,
        deserialize_with = "crate::answer::text",
        skip_serializing_if = "Option::is_none"
    )]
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

monobank_core::endpoints! {
    pub(crate) mod calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;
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
    #[guard(guard_split("split_receivers"))]
    #[doc(alias = "/api/merchant/split-receiver/list")]
    pub fn split_receivers(&self) -> Vec<SplitReceiver> {
        answer::list(ApiRequest::get(LIST))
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
    /// - [`Error::Decode`](crate::Error::Decode): also an answer about another receiver.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[guard(guard_split("split_receiver"))]
    #[doc(alias = "/api/merchant/split-receiver/get-by-id")]
    pub fn split_receiver(&self, receiver: &SplitReceiverId) -> SplitReceiverDetails {
        require_id(receiver.as_str(), "the split receiver id is empty")?;
        let api = ApiRequest::get(BY_ID).query("splitReceiverId", receiver.as_str());
        Call::json_about(
            api,
            receiver.as_str(),
            |answer: &SplitReceiverDetails| answer.id.as_str(),
            "another split receiver",
        )
    }
}

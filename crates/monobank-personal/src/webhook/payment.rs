//! The final state of a payment as the bank sends it to the token's webhook, and the
//! check that a JSON object names no key twice.

use alloc::collections::BTreeSet;
use core::fmt;

use monobank_core::webhook::InvalidBody;
use serde::Deserialize;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use sha2::{Digest as _, Sha256};

use super::event::hex;
use crate::payment::PaymentStatus;
use crate::prelude::*;
use crate::{Currency, Money};

/// The final state of a payment made without a
/// [`callback_url`](crate::payment::PaymentRequest::callback_url): the bank sends it to
/// the token's webhook, with the body of
/// [`Client::payment_status`](crate::Client::payment_status) and without the envelope of
/// the other events (the spec, `v261218`).
///
/// The spec marks no field of it required. An event without its id, status, amount or
/// currency is [`Unparsed`](super::WebhookEvent::Unparsed) instead, so what comes here
/// always has the four; the rest of [`status`](Self::status) may be missing.
///
/// A final state is not a success: look at [`PaymentStatus::status`]. In
/// `partially_completed`, [`amount`](Self::amount) is still the whole sum asked for.
///
/// `Debug` shows the payment's id and status only.
#[derive(Clone)]
pub struct PaymentEvent {
    status: PaymentStatus,
    amount: Money,
    /// The body as sent, written back by `Serialize`.
    raw: Box<RawValue>,
}

impl PaymentEvent {
    /// Reads a body for which [`is_payment`] is true.
    pub(super) fn read(body: &[u8]) -> Result<Self, InvalidBody> {
        let whole: Whole = serde_json::from_slice(body).map_err(InvalidBody::json)?;
        if whole.blank().is_some() {
            return Err(InvalidBody::new("paymentId or status is empty"));
        }
        Ok(Self {
            status: serde_json::from_slice(body).map_err(InvalidBody::json)?,
            amount: Money::new(whole.amount, whole.ccy),
            raw: serde_json::from_slice(body).map_err(InvalidBody::json)?,
        })
    }

    /// The payment, as [`Client::payment_status`](crate::Client::payment_status) returns
    /// it.
    #[must_use]
    pub fn status(&self) -> &PaymentStatus {
        &self.status
    }

    /// The payment, without a copy.
    #[must_use]
    pub fn into_status(self) -> PaymentStatus {
        self.status
    }

    /// The whole sum asked for, always there.
    #[must_use]
    pub fn amount(&self) -> Money {
        self.amount
    }

    pub(super) fn raw(&self) -> &RawValue {
        &self.raw
    }

    pub(super) fn dedup_key(&self) -> String {
        format!(
            "payment|{}",
            hex(&Sha256::digest(self.raw.get().as_bytes()))
        )
    }
}

/// Two events are equal when the bank wrote the same.
impl PartialEq for PaymentEvent {
    fn eq(&self, other: &Self) -> bool {
        self.raw.get() == other.raw.get()
    }
}

impl fmt::Debug for PaymentEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaymentEvent")
            .field("payment_id", &self.status.payment_id)
            .field("status", &self.status.status)
            .finish_non_exhaustive()
    }
}

/// The fields without which this is no state of a payment, read strictly:
/// [`PaymentStatus`] lets most of its fields be missing.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Whole {
    payment_id: String,
    status: String,
    amount: i64,
    ccy: Currency,
}

impl Whole {
    /// The field that is there and says nothing.
    pub(super) fn blank(&self) -> Option<&'static str> {
        if self.payment_id.trim().is_empty() {
            Some("paymentId")
        } else if self.status.trim().is_empty() {
            Some("status")
        } else {
            None
        }
    }
}

/// Whether an object's keys say it is the state of a payment: a `paymentId` and no
/// `type`, which every other event has. A key that came twice is there too: reading the
/// payment then says so.
pub(super) struct Head {
    event_type: bool,
    payment_id: bool,
}

impl<'de> Deserialize<'de> for Head {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(HeadVisitor)
    }
}

struct HeadVisitor;

impl<'de> Visitor<'de> for HeadVisitor {
    type Value = Head;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a map")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Head, A::Error> {
        let mut head = Head {
            event_type: false,
            payment_id: false,
        };
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "type" => head.event_type = true,
                "paymentId" => head.payment_id = true,
                _ => {}
            }
            map.next_value::<IgnoredAny>()?;
        }
        Ok(head)
    }
}

impl Head {
    pub(super) fn is_payment(&self) -> bool {
        self.payment_id && !self.event_type
    }
}

/// Whether `body` is the state of a payment, whole or not.
pub(super) fn is_payment(body: &[u8]) -> bool {
    serde_json::from_slice(body).is_ok_and(|head: Head| head.is_payment())
}

/// Any JSON whose objects name no key twice. `serde_json::Value` keeps the last of two
/// values, so the app would see one the bank may not have meant.
pub(super) struct Unique;

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Self)
    }
}

impl<'de> DeserializeSeed<'de> for Unique {
    type Value = Self;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Unique {
    type Value = Self;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_none<E>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(self)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self, A::Error> {
        while seq.next_element_seed(Self)?.is_some() {}
        Ok(self)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self, A::Error> {
        let mut keys = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key) {
                // The key may be data: it is not named.
                return Err(de::Error::duplicate_field("?"));
            }
            map.next_value_seed(Self)?;
        }
        Ok(self)
    }
}

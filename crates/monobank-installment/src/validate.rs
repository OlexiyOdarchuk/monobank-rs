//! Whether a phone belongs to a monobank client, before you offer installments.

use core::fmt;

use monobank_core::{ApiRequest, Call};
use serde::{Deserialize, Serialize};

#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
// Doc links name `Client::x`; without the async client they go to the blocking client
// or the pure call.
#[cfg(not(feature = "tokio"))]
#[allow(unused_imports, reason = "only doc links use it")]
use crate::LinkClient as Client;
use crate::common::{Phone, initial_opt, redact_opt};
use crate::order::read_only;
use crate::prelude::*;

const VALIDATE_V1: &str = "/api/client/validate";
const VALIDATE_V2: &str = "/api/v2/client/validate";

#[derive(Serialize)]
struct PhoneBody<'a> {
    phone: &'a Phone,
}

#[derive(Deserialize)]
pub(crate) struct Found {
    found: bool,
}

/// The client behind a phone, as the older [`Client::validate_client_v1`] returns it.
///
/// Personal data: `Debug` shows only the first letter of each name and hides the tax
/// number entirely.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "Client")]
pub struct ClientDetails {
    /// First name (`first_name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_name: Option<String>,
    /// Last name (`last_name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_name: Option<String>,
    /// Patronymic (`middle_name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub middle_name: Option<String>,
    /// Tax number, ІПН (`inn`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inn: Option<String>,
}

impl fmt::Debug for ClientDetails {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientDetails")
            .field("first_name", &initial_opt(self.first_name.as_ref()))
            .field("last_name", &initial_opt(self.last_name.as_ref()))
            .field("middle_name", &initial_opt(self.middle_name.as_ref()))
            .field("inn", &redact_opt(self.inn.as_ref()))
            .finish()
    }
}

/// The answer of [`Client::validate_client_v1`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "ValidateClientResponse")]
pub struct ClientValidation {
    /// Whether the phone belongs to a monobank client (`found`).
    pub found: bool,
    /// Who it is (`client`), when found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<ClientDetails>,
}

monobank_core::endpoints! {
    pub(crate) mod validate_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// Whether `phone` belongs to a monobank client, who could pay in installments.
    ///
    /// `POST /api/v2/client/validate`.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/validatsiia-kliientiv/post--api--v2--client--validate).
    ///
    /// The answer is only yes or no, no personal data. Repeated after a temporary
    /// failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400; 401 (the signature is wrong); 403;
    ///   429 (too many requests); 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `phone` is not `+`
    ///   and 1 to 15 digits; nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_installment::{Phone, calls};
    ///
    /// # fn main() -> monobank_installment::Result<()> {
    /// // With the async client:
    /// // `if client.validate_client(&Phone::new("+380501234567")).await? { ... }`
    /// let call = calls::validate_client(&Phone::new("+380501234567"))?;
    /// assert_eq!(call.request().route(), "/api/v2/client/validate");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/api/v2/client/validate")]
    #[doc(alias = "validateClientV2")]
    pub fn validate_client(&self, phone: &Phone) -> bool {
        phone.check("the phone must be + and up to 15 digits")?;
        let api = read_only(ApiRequest::post(VALIDATE_V2).json(&PhoneBody { phone })?);
        Call::json(api).map(|answer: Found| answer.found)
    }

    /// Whether `phone` belongs to a monobank client, with the client's name and tax
    /// number: the older form of [`validate_client`](crate::LinkClient::validate_client).
    ///
    /// `POST /api/client/validate`, deprecated by the bank.
    /// [Official docs](https://monobank.ua/api-docs/chast/servisy/validatsiia-kliientiv/post--api--client--validate).
    ///
    /// # Errors
    ///
    /// As [`validate_client`](crate::LinkClient::validate_client).
    #[doc(alias = "/api/client/validate")]
    #[deprecated(note = "the bank deprecated /api/client/validate; use `validate_client`")]
    // The async and blocking forms run the deprecated pure call.
    #[allow(deprecated)]
    #[doc(alias = "validateClient")]
    pub fn validate_client_v1(&self, phone: &Phone) -> ClientValidation {
        phone.check("the phone must be + and up to 15 digits")?;
        read_only(ApiRequest::post(VALIDATE_V1).json(&PhoneBody { phone })?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_keeps_initials_only() {
        let v: ClientValidation = serde_json::from_str(
            r#"{"found":true,"client":{"first_name":"Олександр","last_name":"Сідоренко","middle_name":"Ігорович","inn":"1234567890"}}"#,
        )
        .unwrap();
        let debug = format!("{v:?}");
        for hidden in ["лександр", "ідоренко", "горович", "1234567890", "7890"]
        {
            assert!(!debug.contains(hidden), "{hidden} in {debug}");
        }
        assert!(debug.contains("О***"), "{debug}");
    }
}

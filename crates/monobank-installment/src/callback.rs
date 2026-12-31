//! The bank's callbacks to `result_callback`: check the signature, then read the state.

use std::borrow::Cow;

use http::header::HeaderMap;
use monobank_core::report;
use monobank_core::webhook::{
    DEFAULT_MAX_BODY_BYTES, DedupKey, InvalidBody, WebhookError, check_body_size,
    refuse_repeated_keys,
};
use monobank_core::{Error, Result, SignatureError};

use crate::Client;
use crate::order::OrderStateInfo;
use crate::sign::{MAC_LEN, SIGNATURE_HEADER, decode_tag, verify, verify_tag};

/// Reads a callback body: `{"order_id", "state", "order_sub_state"}`.
///
/// Call it only on a body whose signature you checked
/// ([`Client::verify_callback`]); [`Client::receive_callback`] does both.
///
/// # Errors
///
/// [`WebhookError::InvalidBody`] if the body is not an order state with `order_id`
/// and `state`, neither of them empty or blank, or has a key twice at any depth, one the
/// SDK does not read too. Its `Display` never quotes the body.
pub fn parse_callback(body: &[u8]) -> std::result::Result<OrderStateInfo, WebhookError> {
    let state = serde_json::from_slice(body).map_err(InvalidBody::json)?;
    refuse_repeated_keys(body)?;
    Ok(state)
}

impl Client {
    /// How the reports of callbacks leave: the client's way, held back, since the
    /// store's secret is the application's and not a key of the bank's.
    fn callback_report_via(&self) -> report::Via {
        self.report_via().clone().with_key_of_the_app()
    }

    /// Checks that `signature` (the callback's `signature` header) is
    /// `base64(HMAC-SHA256(secret, body))` of this client's store secret over the
    /// exact `body` received.
    ///
    /// The comparison takes the same time whatever the signature, so a forger learns
    /// nothing from timing. Check before you read the body: anyone can post to your
    /// callback URL.
    ///
    /// The signature covers the body only, and the bank sends the same body for the
    /// same state, so a captured callback can be posted again, also after a deduper
    /// forgot it or your service restarted. A deduper ([`OrderStateInfo`] implements
    /// [`DedupKey`] for a [`Deduper`](monobank_core::webhook::Deduper)) drops ordinary
    /// redeliveries, but it is no proof: take a callback as a hint, and hand over goods
    /// only on what the bank answers to [`confirm_order`](Self::confirm_order) or
    /// [`order_state`](Self::order_state), or on your own records.
    ///
    /// # Errors
    ///
    /// - [`Error::Signature`] with [`SignatureError::Malformed`]: `signature` is not
    ///   base64 of 32 bytes (a request that was not even shaped right).
    /// - [`Error::Signature`] with [`SignatureError::Mismatch`]: well-formed, but not
    ///   this body's signature with this secret (a forgery, or another store's secret).
    /// - [`Error::InvalidRequest`]: the client's secret is empty, which would let
    ///   anyone sign.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_installment::{Client, Error, SignatureError};
    ///
    /// let client = Client::new("test_store_with_confirm", "secret_98765432--123-123");
    /// let body = br#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"IN_PROCESS","order_sub_state":"WAITING_FOR_STORE_CONFIRM"}"#;
    /// assert!(client.verify_callback(body, "CE1ALTdJn2dCaK6XWvxgcsOwVx8l5eB9n9gwnpwV4Bs=").is_ok());
    /// assert!(matches!(
    ///     client.verify_callback(b"{}", "CE1ALTdJn2dCaK6XWvxgcsOwVx8l5eB9n9gwnpwV4Bs="),
    ///     Err(Error::Signature(SignatureError::Mismatch))
    /// ));
    /// ```
    #[doc(alias = "signature")]
    pub fn verify_callback(&self, body: &[u8], signature: &str) -> Result<()> {
        verify(self.secret(), body, signature.as_bytes())
    }

    /// Checks and reads a callback as your web framework gives it: the headers and the
    /// body as sent.
    ///
    /// Refuses a body over 1 MiB, checks the `signature` header against the body
    /// ([`verify_callback`](Self::verify_callback)), then reads it
    /// ([`parse_callback`]). [`WebhookError::status`] is the HTTP status to answer an
    /// error with; answer a callback you read with 200.
    ///
    /// The bank sends callbacks only when the buyer accepts
    /// (`IN_PROCESS/WAITING_FOR_STORE_CONFIRM`) and when an order fails (`FAIL/*`);
    /// for a QR cart also `SUCCESS/ACTIVE`.
    ///
    /// This checks one delivery and keeps no state. To run a handler once per state,
    /// use the [`Receiver`](crate::webhook::Receiver), which calls this and
    /// deduplicates. It also reports a value the SDK does not know (see
    /// [`monobank_core::report`]); this method reports only a body it cannot read, as it
    /// does not learn what you answer.
    ///
    /// # Errors
    ///
    /// - [`WebhookError::TooLarge`] (413): the body is over 1 MiB.
    /// - [`WebhookError::Signature`] (401): no `signature` header
    ///   ([`SignatureError::Missing`]), not base64 of 32 bytes (`Malformed`), or not
    ///   this body's (`Mismatch`). Do not act on the body.
    /// - [`WebhookError::InvalidBody`] (400): signed, but not an order state.
    /// - [`WebhookError::Handler`] (500): the client's secret is empty.
    ///
    /// # Examples
    ///
    /// A callback is a hint: a captured one can be posted again. So the handler only
    /// answers, and the order is confirmed with the bank before any goods leave:
    ///
    /// ```no_run
    /// use http::header::HeaderMap;
    /// use monobank_installment::{Client, OrderId};
    ///
    /// fn on_callback(client: &Client, headers: &HeaderMap, body: &[u8]) -> u16 {
    ///     match client.receive_callback(headers, body) {
    ///         Ok(state) => {
    ///             if state.is_waiting_for_store_confirm() {
    ///                 // Queue the order for `confirm_and_hand_over`; answer at once.
    ///             }
    ///             200
    ///         }
    ///         Err(e) => e.status().as_u16(),
    ///     }
    /// }
    ///
    /// async fn confirm_and_hand_over(client: &Client, order: &OrderId) -> monobank_installment::Result<()> {
    ///     // The bank, not the callback, says where the order is.
    ///     let mut state = client.order_state(order).await?;
    ///     if state.is_waiting_for_store_confirm() {
    ///         // The docs have the goods handed over now and the order confirmed after;
    ///         // here it is confirmed first.
    ///         state = client.confirm_order(order).await?;
    ///     }
    ///     // Also true when an earlier confirmation went through and its answer was lost.
    ///     if state.is_paid() {
    ///         // Hand over the goods, once per order.
    ///     }
    ///     Ok(())
    /// }
    /// ```
    pub fn receive_callback(
        &self,
        headers: &HeaderMap,
        body: &[u8],
    ) -> std::result::Result<OrderStateInfo, WebhookError> {
        let (state, _not_answered) =
            self.receive_callback_within(headers, body, DEFAULT_MAX_BODY_BYTES)?;
        Ok(state)
    }

    /// [`receive_callback`](Self::receive_callback) with the body limit the
    /// [`Receiver`](crate::webhook::Receiver) was given, and with what is to be reported
    /// of the state once the bank is answered.
    pub(crate) fn receive_callback_within(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        max_body: usize,
    ) -> std::result::Result<(OrderStateInfo, Option<report::Sighting>), WebhookError> {
        check_body_size(body, max_body)?;
        let tag = signature_of(headers)?;
        match verify_tag(self.secret(), body, &tag) {
            Ok(()) => {}
            Err(Error::Signature(e)) => return Err(e.into()),
            Err(e) => return Err(WebhookError::handler(e)),
        }
        // Signed: what the SDK cannot read, or reads with a value it does not know, is
        // reported (`monobank_core::report`: names and JSON types only).
        let watch = report::DecodeWatch::start();
        let parsed = parse_callback(body);
        let unknown = watch.saw_unknown();
        drop(watch);
        const WHERE: &str = "webhook:installment";
        let via = &self.callback_report_via();
        match parsed {
            Ok(state) => {
                let seen =
                    report::Sighting::read::<OrderStateInfo>(WHERE, via, headers, body, unknown);
                Ok((state, seen))
            }
            // Known at once: no handler gets it.
            Err(error) => {
                report::Sighting::unread::<OrderStateInfo>(WHERE, via, headers, body).answered(400);
                Err(error)
            }
        }
    }
}

/// The signature of a callback, decoded: all that can be refused without its body.
pub(crate) fn signature_of(
    headers: &HeaderMap,
) -> std::result::Result<[u8; MAC_LEN], SignatureError> {
    let signature = headers
        .get(SIGNATURE_HEADER.as_str())
        .ok_or(SignatureError::Missing)?;
    decode_tag(signature.as_bytes())
}

impl DedupKey for OrderStateInfo {
    /// `order_id|state|order_sub_state`: the whole of what a callback says, so each
    /// change of state is new and a redelivery of the same one is a duplicate.
    ///
    /// `None` when `order_id` is empty, which no callback read by this SDK has (it is
    /// refused): only a value changed in code.
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        if self.order_id.as_str().is_empty() {
            return None;
        }
        let sub = self.order_sub_state.as_ref().map_or("", |s| s.as_str());
        Some(Cow::Owned(format!(
            "{}|{}|{sub}",
            self.order_id, self.state
        )))
    }

    /// The order: its states are handled one after the other in one process.
    fn serial_key(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(self.order_id.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use http::header::HeaderValue;

    use super::*;
    use crate::order::{OrderState, OrderSubState};

    const BODY: &[u8] = br#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"IN_PROCESS","order_sub_state":"WAITING_FOR_STORE_CONFIRM"}"#;
    /// go-monobank-sdk's `Client.Sign` of `BODY` with the sandbox secret.
    const SIGNATURE: &str = "CE1ALTdJn2dCaK6XWvxgcsOwVx8l5eB9n9gwnpwV4Bs=";

    fn client() -> Client {
        Client::new("test_store_with_confirm", "secret_98765432--123-123")
    }

    fn headers(signature: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("signature", HeaderValue::from_str(signature).unwrap());
        headers
    }

    /// Reports of callbacks are held: the store's secret comes from the application. A
    /// client set up for tests has a reason of its own, and the proxy is kept.
    #[test]
    fn reports_of_callbacks_are_held() {
        let via = |client: &Client| format!("{:?}", client.callback_report_via());
        let builder = || Client::builder("store", "secret");
        let app = via(&client());
        assert!(app.contains("comes from the application"), "{app}");
        let proxied = builder().proxy("http://127.0.0.1:9").build().unwrap();
        let proxied = via(&proxied);
        assert!(proxied.contains("comes from the application"), "{proxied}");
        assert!(proxied.contains("proxy: true"), "{proxied}");
        let mock = builder().base_url("http://127.0.0.1:9").build().unwrap();
        let mock = via(&mock);
        assert!(mock.contains("base URL is overridden"), "{mock}");
        // Its calls are the bank's answers, whatever the secret: not held.
        assert!(format!("{:?}", client().report_via()).contains("held: None"));
    }

    #[test]
    fn a_signed_callback_is_read() {
        let state = client()
            .receive_callback(&headers(SIGNATURE), BODY)
            .unwrap();
        assert_eq!(
            state.order_id.as_str(),
            "fa4a8249-336e-4e6d-9b85-79bc8be62377"
        );
        assert_eq!(state.state, OrderState::InProcess);
        assert_eq!(
            state.order_sub_state,
            Some(OrderSubState::WaitingForStoreConfirm)
        );
        assert!(state.is_waiting_for_store_confirm());
        assert_eq!(
            state.dedup_key().unwrap(),
            "fa4a8249-336e-4e6d-9b85-79bc8be62377|IN_PROCESS|WAITING_FOR_STORE_CONFIRM"
        );
    }

    #[test]
    fn forged_and_broken_callbacks_are_refused() {
        let client = client();
        let status = |h: &HeaderMap, body: &[u8]| client.receive_callback(h, body).unwrap_err();
        let err = status(&HeaderMap::new(), BODY);
        assert!(matches!(
            err,
            WebhookError::Signature(SignatureError::Missing)
        ));
        assert_eq!(err.status(), 401);
        let err = status(&headers(&SIGNATURE[..43]), BODY);
        assert!(matches!(
            err,
            WebhookError::Signature(SignatureError::Malformed)
        ));
        let tampered = br#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"SUCCESS","order_sub_state":"ACTIVE"}"#;
        let err = status(&headers(SIGNATURE), tampered);
        assert!(matches!(
            err,
            WebhookError::Signature(SignatureError::Mismatch)
        ));
        let other = Client::new("store", "another secret");
        assert!(matches!(
            other.receive_callback(&headers(SIGNATURE), BODY),
            Err(WebhookError::Signature(SignatureError::Mismatch))
        ));
        let big = vec![b' '; DEFAULT_MAX_BODY_BYTES + 1];
        assert_eq!(status(&headers(SIGNATURE), &big).status(), 413);
        let empty_secret = Client::new("store", "");
        assert_eq!(
            empty_secret
                .receive_callback(&headers(SIGNATURE), BODY)
                .unwrap_err()
                .status(),
            500
        );
    }

    #[test]
    fn a_signed_body_that_is_no_state_is_invalid() {
        let client = client();
        let body = br#"{"hello":"world"}"#;
        let signature = crate::sign::sign(client.secret(), body).unwrap();
        let err = client
            .receive_callback(&headers(&signature), body)
            .unwrap_err();
        assert_eq!(err.status(), 400);
        assert!(!err.to_string().contains("hello"), "{err}");
        assert!(parse_callback(b"").is_err());
        let fail = parse_callback(
            br#"{"order_id":"o","state":"FAIL","order_sub_state":"CONFIRM_TIME_EXPIRED"}"#,
        )
        .unwrap();
        assert!(fail.state.is_terminal() && !fail.state.is_success());
        assert_eq!(
            fail.order_sub_state,
            Some(OrderSubState::ConfirmTimeExpired)
        );
    }

    /// A signed callback reaches the application whatever stands in the fields it can do
    /// without; nothing is guessed from them.
    #[test]
    fn odd_optional_fields_do_not_refuse_a_signed_callback() {
        let client = client();
        let read = |body: &str| {
            let signature = crate::sign::sign(client.secret(), body.as_bytes()).unwrap();
            client.receive_callback(&headers(&signature), body.as_bytes())
        };
        for odd in ["5", r#"{"uk":"x"}"#, "[]", "true", "null"] {
            let state = read(&format!(
                r#"{{"order_id":"o","state":"SUCCESS","order_sub_state":"ACTIVE","message":{odd}}}"#
            ))
            .unwrap();
            assert_eq!(state.message, None, "{odd}");
            assert_eq!(state.order_sub_state, Some(OrderSubState::Active));
            let state = read(&format!(
                r#"{{"order_id":"o","state":"IN_PROCESS","order_sub_state":{odd},"message":"m"}}"#
            ))
            .unwrap();
            assert_eq!(state.order_sub_state, None, "{odd}");
            assert_eq!(state.message.as_deref(), Some("m"));
            assert!(!state.is_waiting_for_store_confirm());
        }
        let new = read(r#"{"order_id":"o","state":"FAIL","order_sub_state":"NEW"}"#).unwrap();
        assert_eq!(new.order_sub_state, Some(OrderSubState::from("NEW")));
        // What the callback is about stays required, and the signature comes first.
        for body in [
            r#"{"state":"FAIL","message":5}"#,
            r#"{"order_id":5,"state":"FAIL"}"#,
            r#"{"order_id":"o","message":5}"#,
            r#"{"order_id":"o","state":5}"#,
        ] {
            assert_eq!(read(body).unwrap_err().status(), 400, "{body}");
        }
        let odd = br#"{"order_id":"o","state":"FAIL","message":5}"#;
        let error = client.receive_callback(&headers(SIGNATURE), odd);
        assert_eq!(error.unwrap_err().status(), 401);
    }
}

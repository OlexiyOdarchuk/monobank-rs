//! The HMAC-SHA256 that signs every request and every callback of the installment API.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use monobank_core::reqwest::header::{HeaderName, HeaderValue};
use monobank_core::{
    Authorizer, Error, InvalidRequest, Result, Secret, SignableRequest, SignatureError,
};
use sha2::Sha256;

/// The header with the store's id (`store-id`).
pub const STORE_ID_HEADER: HeaderName = HeaderName::from_static("store-id");

/// The header with the body's signature (`signature`), on requests and on callbacks.
pub const SIGNATURE_HEADER: HeaderName = HeaderName::from_static("signature");

/// The length of an HMAC-SHA256.
const MAC_LEN: usize = 32;

type HmacSha256 = Hmac<Sha256>;

/// `base64(HMAC-SHA256(secret, body))`, with the standard alphabet and padding.
pub(crate) fn sign(secret: &Secret, body: &[u8]) -> Result<String> {
    Ok(STANDARD.encode(mac(secret, body)?.finalize().into_bytes()))
}

fn mac(secret: &Secret, body: &[u8]) -> Result<HmacSha256> {
    // Anyone can compute an HMAC under an empty key, so it would sign nothing.
    if secret.is_empty() {
        return Err(InvalidRequest::new("the store secret is empty").into());
    }
    let mut mac = HmacSha256::new_from_slice(secret.expose_secret().as_bytes())
        .map_err(|_| -> Error { InvalidRequest::new("the store secret cannot key HMAC").into() })?;
    mac.update(body);
    Ok(mac)
}

/// Checks `signature` against `body` in constant time.
pub(crate) fn verify(secret: &Secret, body: &[u8], signature: &[u8]) -> Result<()> {
    let tag = STANDARD
        .decode(signature)
        .map_err(|_| SignatureError::Malformed)?;
    if tag.len() != MAC_LEN {
        return Err(SignatureError::Malformed.into());
    }
    // `verify_slice` compares in constant time.
    mac(secret, body)?
        .verify_slice(&tag)
        .map_err(|_| SignatureError::Mismatch.into())
}

/// Signs each request: `store-id` and `signature` over the exact body bytes sent. The
/// transport calls it before every attempt with the same bytes, so a repeat carries the
/// same signature.
#[derive(Clone)]
pub(crate) struct StoreAuth {
    store_id: String,
    secret: Secret,
}

impl StoreAuth {
    pub(crate) fn new(store_id: String, secret: Secret) -> Self {
        Self { store_id, secret }
    }

    pub(crate) fn store_id(&self) -> &str {
        &self.store_id
    }

    pub(crate) fn secret(&self) -> &Secret {
        &self.secret
    }
}

impl fmt::Debug for StoreAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoreAuth")
            .field("store_id", &self.store_id)
            .field("secret", &self.secret)
            .finish()
    }
}

impl Authorizer for StoreAuth {
    fn authorize(&self, request: &mut SignableRequest<'_>) -> Result<()> {
        if self.store_id.trim().is_empty() {
            return Err(InvalidRequest::new("the store id is empty").into());
        }
        let store_id = HeaderValue::from_str(&self.store_id).map_err(|_| -> Error {
            InvalidRequest::new("the store id has characters not allowed in an HTTP header").into()
        })?;
        let mut signature =
            HeaderValue::from_str(&sign(&self.secret, request.body())?).map_err(|_| -> Error {
                InvalidRequest::new("the signature is not a header value").into()
            })?;
        // A signature with its body is a valid request: keep it out of HTTP/2 header
        // tables and `Debug` of the headers.
        signature.set_sensitive(true);
        let headers = request.headers_mut();
        headers.insert(STORE_ID_HEADER, store_id);
        headers.insert(SIGNATURE_HEADER, signature);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use monobank_core::reqwest::Method;
    use monobank_core::reqwest::header::HeaderMap;

    use super::*;

    /// The sandbox secret from the docs; vectors from go-monobank-sdk's `Client.Sign`.
    const SECRET: &str = "secret_98765432--123-123";

    fn secret() -> Secret {
        Secret::from(SECRET)
    }

    #[test]
    fn signatures_match_go_monobank_sdk() {
        for (body, want) in [
            ("", "BMNffZKxcGdSDEBDOj83VVBSeVMefE9tqUO6PpklO/Y="),
            (
                r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377"}"#,
                "2OCzmDuYRtmfj6PzlWiuiQNVuOPD9SK0HdBwPnEtr4o=",
            ),
            (
                r#"{"store_order_id":"ORD-001","client_phone":"+380501234567","total_sum":1500.00}"#,
                "SbLPUP8S+eyJsQvnOtlp+k7mw24c1BcxEbTyZh1VHLg=",
            ),
            (
                r#"{"phone":"+380501234561"}"#,
                "0+mvAq/s6YJc8FfnxO3NydviLu79IJ70fE1Cvd2+Ndo=",
            ),
            (
                r#"{"name":"Телевізор"}"#,
                "DbRRGofTYe6Ikn9Ar4t2JhaAb9BAa2juIcSGjjBvUp4=",
            ),
        ] {
            assert_eq!(sign(&secret(), body.as_bytes()).unwrap(), want, "{body}");
            verify(&secret(), body.as_bytes(), want.as_bytes()).unwrap();
        }
    }

    #[test]
    fn verify_tells_a_wrong_length_from_a_wrong_mac() {
        let body = br#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"IN_PROCESS","order_sub_state":"WAITING_FOR_STORE_CONFIRM"}"#;
        let good = "CE1ALTdJn2dCaK6XWvxgcsOwVx8l5eB9n9gwnpwV4Bs=";
        verify(&secret(), body, good.as_bytes()).unwrap();
        let err = |sig: &[u8], body: &[u8]| match verify(&secret(), body, sig) {
            Err(Error::Signature(e)) => e,
            other => panic!("{other:?}"),
        };
        // Go: ErrCallbackBadLength.
        assert_eq!(err(&good.as_bytes()[..43], body), SignatureError::Malformed);
        assert_eq!(err(b"", body), SignatureError::Malformed);
        assert_eq!(err(b"not base64!", body), SignatureError::Malformed);
        assert_eq!(
            err(STANDARD.encode([0u8; 31]).as_bytes(), body),
            SignatureError::Malformed
        );
        assert_eq!(
            err(format!(" {good}").as_bytes(), body),
            SignatureError::Malformed
        );
        // Go: ErrCallbackSignatureMismatch.
        assert_eq!(err(good.as_bytes(), b"{}"), SignatureError::Mismatch);
        assert_eq!(
            err(STANDARD.encode([0u8; 32]).as_bytes(), body),
            SignatureError::Mismatch
        );
        let other = sign(&Secret::from("another secret"), body).unwrap();
        assert_eq!(err(other.as_bytes(), body), SignatureError::Mismatch);
    }

    #[test]
    fn an_empty_secret_signs_and_verifies_nothing() {
        let empty = Secret::from("");
        // Anyone could make this one.
        let forged = STANDARD.encode(
            HmacSha256::new_from_slice(b"")
                .unwrap()
                .chain_update(b"{}")
                .finalize()
                .into_bytes(),
        );
        assert!(matches!(
            verify(&empty, b"{}", forged.as_bytes()),
            Err(Error::InvalidRequest(_))
        ));
        assert!(matches!(sign(&empty, b"{}"), Err(Error::InvalidRequest(_))));
    }

    fn authorize(auth: &StoreAuth, body: &[u8]) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        auth.authorize(&mut SignableRequest::new(
            &Method::POST,
            "/api/order/state",
            None,
            body,
            &mut headers,
        ))?;
        Ok(headers)
    }

    #[test]
    fn authorizer_sets_both_headers() {
        let auth = StoreAuth::new("test_store_with_confirm".to_owned(), secret());
        let body = br#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377"}"#;
        let headers = authorize(&auth, body).unwrap();
        assert_eq!(headers.get("store-id").unwrap(), "test_store_with_confirm");
        let signature = headers.get("signature").unwrap();
        assert_eq!(signature, "2OCzmDuYRtmfj6PzlWiuiQNVuOPD9SK0HdBwPnEtr4o=");
        assert!(signature.is_sensitive());
        assert!(!format!("{headers:?}").contains("2OCzmDuY"));
        assert!(!format!("{auth:?}").contains(SECRET));
    }

    #[test]
    fn authorizer_refuses_bad_credentials() {
        for (store, secret) in [("", SECRET), (" ", SECRET), ("a\nb", SECRET), ("store", "")] {
            let auth = StoreAuth::new(store.to_owned(), Secret::from(secret));
            assert!(
                matches!(authorize(&auth, b"{}"), Err(Error::InvalidRequest(_))),
                "{store:?}"
            );
        }
    }
}

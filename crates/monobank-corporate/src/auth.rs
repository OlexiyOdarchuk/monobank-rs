//! Signing each request: `X-Time`, `X-Sign` and `X-Key-Id`.
//!
//! The signing itself is pure: the time comes in as an argument, so it builds without
//! `std` and a device signs with its own clock. Only the front-ends' [`Authorizer`]
//! reads the system clock.

#[cfg(any(feature = "tokio", feature = "blocking"))]
use alloc::sync::Arc;

#[cfg(any(feature = "tokio", feature = "blocking"))]
use monobank_core::{Authorizer, SignableRequest};
use monobank_core::{Error, HeaderName, HeaderValue, Headers, InvalidRequest, Result};

use crate::endpoints::{REGISTRATION, REGISTRATION_CANCEL, REGISTRATION_STATUS};
use crate::key::CorporateKey;
use crate::prelude::*;

/// `X-Key-Id`: the id of the company's key.
pub(crate) const X_KEY_ID: HeaderName = HeaderName::from_static("x-key-id");
/// `X-Time`: Unix seconds when the request was signed.
pub(crate) const X_TIME: HeaderName = HeaderName::from_static("x-time");
/// `X-Sign`: the signature.
pub(crate) const X_SIGN: HeaderName = HeaderName::from_static("x-sign");
/// `X-Request-Id`: the client's access (`tokenRequestId`).
pub(crate) const X_REQUEST_ID: &str = "x-request-id";
/// `X-Permissions`: the permissions an access request asks for.
pub(crate) const X_PERMISSIONS: &str = "x-permissions";

/// The string the bank checks `X-Sign` against: `X-Time`, then `X-Request-Id` (calls
/// for a client's data) or `X-Permissions` (`POST /personal/auth/request`, when sent),
/// then the path, with no separators. The path is the one on the wire (percent-encoded)
/// without the host and without the query (the spec: "query-параметри не
/// підписуються").
pub(crate) fn string_to_sign(time: i64, actor: &str, path: &str) -> String {
    format!("{time}{actor}{path}")
}

/// Whether a call to `path` sends `X-Key-Id`. The registration calls do not: the spec
/// lists none there (the key has no id at the bank yet; the bank checks the signature
/// with `pubkey`).
fn sends_key_id(path: &str) -> bool {
    ![REGISTRATION, REGISTRATION_STATUS, REGISTRATION_CANCEL].contains(&path)
}

/// Signs a request for `path` at `time` (Unix seconds) with `key` and puts `X-Key-Id`
/// (except for registration), `X-Time` and `X-Sign` into `headers`. The actor is read
/// from the request's own `X-Request-Id` or `X-Permissions` in `headers`, so what is
/// signed is what is sent.
pub(crate) fn sign_into(
    key: &CorporateKey,
    path: &str,
    time: i64,
    headers: &mut Headers,
) -> Result<()> {
    let actor = actor(headers)?;
    let message = string_to_sign(time, &actor, path);
    let mut sign = HeaderValue::from_str(&key.sign(message.as_bytes()))
        .map_err(|_| invalid("the signature is not a header value"))?;
    // With its `X-Time` the signature is a valid request for 10 minutes: keep it out
    // of HTTP/2 header tables and the `Debug` of the headers.
    sign.set_sensitive(true);
    if sends_key_id(path) {
        let key_id = HeaderValue::from_str(key.key_id().as_str())
            .map_err(|_| invalid("the key id is not a header value"))?;
        headers.insert(X_KEY_ID, key_id);
    }
    headers.insert(X_TIME, HeaderValue::from(time));
    headers.insert(X_SIGN, sign);
    Ok(())
}

/// Signs every attempt of a request with the company's key.
///
/// The transport calls it before each attempt, so a repeated request gets a new
/// `X-Time` and a new signature (the bank refuses an `X-Time` more than 10 minutes off;
/// go-audit C1).
#[cfg(any(feature = "tokio", feature = "blocking"))]
#[derive(Debug, Clone)]
pub(crate) struct CorporateAuth {
    key: Arc<CorporateKey>,
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
impl CorporateAuth {
    /// Signs with `key`.
    pub(crate) fn new(key: Arc<CorporateKey>) -> Self {
        Self { key }
    }

    /// The headers for the request signed at `time`; split out for tests with a fixed
    /// time.
    fn sign_at(&self, request: &mut SignableRequest<'_>, time: i64) -> Result<()> {
        // The path is borrowed from the request, the headers mutably: copy the path.
        let path = request.path().to_owned();
        sign_into(&self.key, &path, time, request.headers_mut())
    }
}

#[cfg(any(feature = "tokio", feature = "blocking"))]
impl Authorizer for CorporateAuth {
    fn authorize(&self, request: &mut SignableRequest<'_>) -> Result<()> {
        self.sign_at(request, jiff::Timestamp::now().as_second())
    }
}

/// `X-Request-Id` if the request has it, else `X-Permissions`, else nothing.
fn actor(headers: &Headers) -> Result<String> {
    let value = headers
        .get(X_REQUEST_ID)
        .or_else(|| headers.get(X_PERMISSIONS));
    match value {
        None => Ok(String::new()),
        Some(value) => value
            .to_str()
            .map(str::to_owned)
            .map_err(|_| invalid("X-Request-Id or X-Permissions is not visible ASCII")),
    }
}

fn invalid(message: &'static str) -> Error {
    InvalidRequest::new(message).into()
}

#[cfg(test)]
#[cfg(any(feature = "tokio", feature = "blocking"))]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use k256::ecdsa::signature::Verifier as _;
    use k256::ecdsa::{Signature, VerifyingKey};
    use monobank_core::{Headers as HeaderMap, Method};

    use super::*;
    use crate::key::tests::SEC1;

    fn key() -> Arc<CorporateKey> {
        Arc::new(CorporateKey::from_pem(SEC1).unwrap())
    }

    fn verifies(message: &str, sign: &str) -> bool {
        let der = STANDARD.decode(sign).unwrap();
        let signature = Signature::from_der(&der).unwrap();
        // go-monobank-sdk's signer gives the high `s` half the time, which k256 alone
        // refuses (BIP 62); both are valid ECDSA.
        VerifyingKey::from_sec1_bytes(&key().public_key().to_sec1_bytes())
            .unwrap()
            .verify(message.as_bytes(), &signature.normalize_s())
            .is_ok()
    }

    /// Requests go-monobank-sdk signed with [`SEC1`] (`auth.CorpAuthMaker` and
    /// `Corp.SetAuth` on real `http.Request`s) on 2026-12-17: method, path, `X-Time`,
    /// `X-Request-Id`, `X-Permissions`, `X-Sign`. Its signatures are random (`ecdsa.
    /// SignASN1`), so they cannot be compared byte for byte: each must verify over the
    /// string this crate builds, which pins the order and the absence of separators
    /// and of the query.
    const GO_VECTORS: [(&str, &str, &str, &str, &str); 5] = [
        (
            "/personal/corp/settings",
            "1797499417",
            "",
            "",
            "MEYCIQCtN5CBzDDaNRVlzfwZwfE7IF+WLNyDDe/iPnDMMwDVTAIhAM4jPZE811JgnZqfso9TvFcflHsKNJXXcCgiSDDDuIM7",
        ),
        (
            "/personal/client-info",
            "1797499417",
            "uLkwh3NzFAfEkj7urj5C7AU_",
            "",
            "MEUCIEGUQSb/8gNUBXgneYGhoCOdc9mJCaWDWa55oxe8dD79AiEAy4GrLba4lmXX7c5/7MlPG2z2ftSwqE/smNntVJceDUw=",
        ),
        (
            "/personal/auth/request",
            "1797499417",
            "",
            "psf",
            "MEYCIQCXWFFoCZx2dF4yUNzhaPXE/BI1J4jjDLZtzHep1LDMVgIhAO7ow7tNm9X4qcv5kOZXtWG/eTe6dFuNtv2DuJKeJqid",
        ),
        (
            "/personal/statement/kKGVoZuHWzqVoZuH/1554466347/1554476347",
            "1797499417",
            "uLkwh3NzFAfEkj7urj5C7AU_",
            "",
            "MEQCIFeLMYIcEhHZ9ERoFwFBDbjizPzGbOtnhFL3JfmpCGdJAiBM2I3TvDkXyAkLL8h8HKFjcOiHPe/JfsPklFGJl41r6A==",
        ),
        (
            // Sent with `?requestId=sGtN4FnxYORZQU5Me1HbYhQ`, which is not signed.
            "/personal/signature/status",
            "1797499417",
            "",
            "",
            "MEUCIQDABBlN64LNWaT0qOmDp7JKslebRjwEbhXD2wtFOcMgigIgarcEB/uFiYYhvKxQzgJdwsciE2Pse3z9ic7Z9K2J478=",
        ),
    ];

    /// Signs like the transport does, at a fixed time.
    fn sign(
        auth: &CorporateAuth,
        path: &str,
        query: Option<&str>,
        request_id: &str,
        permissions: &str,
        time: i64,
    ) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if !request_id.is_empty() {
            headers.insert(X_REQUEST_ID, HeaderValue::from_str(request_id).unwrap());
        }
        if !permissions.is_empty() {
            headers.insert(X_PERMISSIONS, HeaderValue::from_str(permissions).unwrap());
        }
        let mut request = SignableRequest::new(&Method::GET, path, query, b"", &mut headers);
        auth.sign_at(&mut request, time).unwrap();
        headers
    }

    #[test]
    fn go_signatures_verify_over_the_string_this_crate_signs() {
        let auth = CorporateAuth::new(key());
        for (path, time, request_id, permissions, go_sign) in GO_VECTORS {
            let time: i64 = time.parse().unwrap();
            let actor = if request_id.is_empty() {
                permissions
            } else {
                request_id
            };
            let message = string_to_sign(time, actor, path);
            assert!(verifies(&message, go_sign), "{path}");
            // And this crate's signature of the same request verifies the same way.
            let headers = sign(
                &auth,
                path,
                Some("requestId=x"),
                request_id,
                permissions,
                time,
            );
            let ours = headers.get(X_SIGN).unwrap().to_str().unwrap();
            assert!(verifies(&message, ours), "{path}");
            assert_eq!(headers.get(X_TIME).unwrap(), time.to_string().as_str());
            assert_eq!(
                headers.get(X_KEY_ID).unwrap(),
                "27be533dc9936c940c86dd8dcac89aaf67d9b92f"
            );
        }
    }

    /// Signatures of this crate (deterministic, RFC 6979) that go-monobank-sdk's
    /// `ecdsa.VerifyASN1` with the key of [`SEC1`] accepted on 2026-12-17.
    #[test]
    fn signatures_go_monobank_sdk_verified() {
        let auth = CorporateAuth::new(key());
        let headers = sign(
            &auth,
            "/personal/corp/settings",
            None,
            "",
            "",
            1_797_499_417,
        );
        assert_eq!(headers.get(X_SIGN).unwrap(), GO_VERIFIED_SETTINGS);
        let headers = sign(
            &auth,
            "/personal/client-info",
            None,
            "uLkwh3NzFAfEkj7urj5C7AU_",
            "",
            1_797_499_417,
        );
        assert_eq!(headers.get(X_SIGN).unwrap(), GO_VERIFIED_CLIENT_INFO);
    }

    const GO_VERIFIED_SETTINGS: &str = "MEUCIQCjwbjDVnpQ5QxnQg23JQi+UfdnSdCwu8aEpzm6YXk6JgIgLkXwHrPIILwupSQ4el9Gy/8QzlByvabjNe/kAhuao4c=";
    const GO_VERIFIED_CLIENT_INFO: &str = "MEQCIBF/8khtm9hWtL0K6UbiQwGTBp0jSPmSUIQxa5em1agvAiB0i+iOgzELVPF4xhkWMEHQijhpQPaSdOFdZBs+K92zaw==";

    #[test]
    fn the_signature_is_sensitive_and_registration_has_no_key_id() {
        let headers = sign(
            &CorporateAuth::new(key()),
            "/personal/auth/registration",
            None,
            "",
            "",
            1,
        );
        assert!(headers.get(X_KEY_ID).is_none());
        assert!(headers.get(X_SIGN).unwrap().is_sensitive());
        assert!(!format!("{headers:?}").contains("ME"));
    }

    #[test]
    fn x_request_id_wins_over_x_permissions() {
        let auth = CorporateAuth::new(key());
        let headers = sign(&auth, "/p", None, "rid", "psf", 7);
        let sign = headers.get(X_SIGN).unwrap().to_str().unwrap();
        assert!(verifies("7rid/p", sign));
    }

    proptest::proptest! {
        // ECDSA in a debug build is slow; 32 cases still cover the shapes.
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(32))]
        /// Any request: the signature covers exactly `X-Time` + actor + path, and the
        /// query never.
        #[test]
        fn signs_time_actor_and_path(
            time in 0_i64..4_000_000_000,
            path in "/[a-zA-Z0-9/_%.-]{0,40}",
            request_id in "[a-zA-Z0-9_-]{0,24}",
            query in proptest::option::of("[a-z]{1,5}=[a-z0-9]{0,10}"),
        ) {
            let headers = sign(&CorporateAuth::new(key()), &path, query.as_deref(), &request_id, "", time);
            let sign = headers.get(X_SIGN).unwrap().to_str().unwrap();
            let message = format!("{time}{request_id}{path}");
            proptest::prop_assert!(verifies(&message, sign));
        }
    }
}

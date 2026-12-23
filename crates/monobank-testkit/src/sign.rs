use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit as _, Mac};
use http::{HeaderMap, HeaderValue, header::CONTENT_TYPE};
use k256::ecdsa::signature::Signer as _;
use monobank_core::{Result, Secret};
use p256::pkcs8::{EncodePublicKey as _, LineEnding};
use sha1::{Digest as _, Sha1};
use sha2::Sha256;
use std::fmt::Write as _;

use crate::invalid;

/// Headers and the exact bytes to pass to a receiver or send by POST.
#[non_exhaustive]
pub struct SignedBody {
    /// Includes the signature and JSON content type.
    pub headers: HeaderMap,
    /// Reformatting JSON after signing would invalidate the signature.
    pub body: Vec<u8>,
}

fn header(value: &str) -> Result<HeaderValue> {
    HeaderValue::from_str(value).map_err(|_| invalid("invalid test header"))
}

fn signed(body: Vec<u8>, name: &'static str, signature: &[u8]) -> Result<SignedBody> {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(name, header(&STANDARD.encode(signature))?);
    Ok(SignedBody { headers, body })
}

fn random_bytes() -> Result<[u8; 32]> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| invalid("could not generate test key"))?;
    Ok(bytes)
}

/// Signs personal webhooks. Serve its key with [`MockMonobank::mount_server_key`](crate::MockMonobank::mount_server_key).
pub struct PersonalWebhookSigner {
    key: k256::ecdsa::SigningKey,
    pub(crate) id: String,
    pub(crate) public: String,
}

impl PersonalWebhookSigner {
    /// Generates a throwaway secp256k1 key.
    ///
    /// # Errors
    /// Returns `Error::InvalidRequest` if key generation fails.
    pub fn new() -> Result<Self> {
        let key = k256::ecdsa::SigningKey::from_slice(&random_bytes()?)
            .map_err(|_| invalid("invalid secp256k1 test key"))?;
        let point = key.verifying_key().to_sec1_point(false);

        let mut id = String::with_capacity(40);
        for b in Sha1::digest(point.as_bytes()) {
            write!(id, "{b:02x}").map_err(|_| invalid("could not encode key id"))?;
        }
        Ok(Self {
            key,
            id,
            public: STANDARD.encode(point.as_bytes()),
        })
    }

    /// Signs the original bytes with raw `r||s` in `X-Sign` and sets `X-Key-Id`.
    ///
    /// # Errors
    /// Returns `Error::InvalidRequest` if signing or header encoding fails.
    pub fn sign(&self, body: impl Into<Vec<u8>>) -> Result<SignedBody> {
        let body = body.into();
        let signature: k256::ecdsa::Signature = self
            .key
            .try_sign(&body)
            .map_err(|_| invalid("personal test signature failed"))?;
        let mut post = signed(body, "x-sign", &signature.to_bytes())?;
        post.headers.insert("x-key-id", header(&self.id)?);
        Ok(post)
    }
}

/// Signs acquiring webhooks. Serve its key with [`MockMonobank::mount_pubkey`](crate::MockMonobank::mount_pubkey).
pub struct AcquiringWebhookSigner {
    key: p256::ecdsa::SigningKey,
    pub(crate) public: String,
}

impl AcquiringWebhookSigner {
    /// Generates a throwaway P-256 key.
    ///
    /// # Errors
    /// Returns `Error::InvalidRequest` if key generation or PEM encoding fails.
    pub fn new() -> Result<Self> {
        let key = p256::ecdsa::SigningKey::from_slice(&random_bytes()?)
            .map_err(|_| invalid("invalid P-256 test key"))?;
        let pem = key
            .verifying_key()
            .to_public_key_pem(LineEnding::LF)
            .map_err(|_| invalid("could not encode P-256 test key"))?;
        Ok(Self {
            key,
            public: STANDARD.encode(pem),
        })
    }

    /// Signs the original bytes with a DER signature in `X-Sign`.
    ///
    /// # Errors
    /// Returns `Error::InvalidRequest` if signing or header encoding fails.
    pub fn sign(&self, body: impl Into<Vec<u8>>) -> Result<SignedBody> {
        let body = body.into();
        let signature: p256::ecdsa::Signature = self
            .key
            .try_sign(&body)
            .map_err(|_| invalid("acquiring test signature failed"))?;
        signed(body, "x-sign", signature.to_der().as_bytes())
    }
}

/// Signs installment callbacks with the same synthetic secret as the store client.
pub struct InstallmentSigner(Secret);

impl InstallmentSigner {
    /// Takes the test store secret.
    #[must_use]
    pub fn new(secret: impl Into<Secret>) -> Self {
        Self(secret.into())
    }

    /// Signs the original bytes with HMAC-SHA256 in `signature`.
    ///
    /// # Errors
    /// Returns `Error::InvalidRequest` if key initialization or header encoding fails.
    pub fn sign(&self, body: impl Into<Vec<u8>>) -> Result<SignedBody> {
        let body = body.into();
        let mut mac = Hmac::<Sha256>::new_from_slice(self.0.expose_secret().as_bytes())
            .map_err(|_| invalid("invalid test store key"))?;
        mac.update(&body);
        signed(body, "signature", &mac.finalize().into_bytes())
    }
}

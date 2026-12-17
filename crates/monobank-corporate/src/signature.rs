//! monoКЕП: asking a client to sign documents with their qualified electronic signature
//! in the monobank app.
//!
//! 1. Hash each document (ГОСТ 34.311-95, or ДСТУ 7564 Купина-256) and make a
//!    [`SignatureRequest`]; [`Client::create_signature`](crate::Client::create_signature)
//!    (`POST /personal/signature/create`) returns a deeplink for the client.
//! 2. The client opens it and signs in the app, by hand (there is no signing without
//!    them). The request lives 3 days.
//! 3. [`Client::signature_status`](crate::Client::signature_status)
//!    (`GET /personal/signature/status`) gives each document's state and, once signed,
//!    the signers with their signatures (base64; they can be checked at
//!    <https://czo.gov.ua/verify>).
//!
//! monoКЕП is open to every company without extra permissions. Do not ask for the same
//! document again while a request for it is still open: the bank says that can make
//! signing fail in the app.
//!
//! # Callback
//!
//! With [`SignatureRequest::callback_url`] the bank POSTs the body of
//! `GET /personal/signature/status` there when the state changes; answer 200.
//! [`parse_callback`] reads it.
//!
//! **The callback is not authenticated.** The spec (`v261113`) says it carries the
//! bank's `X-Key-Id` and `X-Sign` headers, but monobank staff said in the API
//! developer chat on 2026-12-14 that it does not (the signatures are in the body) and
//! that the docs would be fixed. So anyone who learns the URL can post a made-up
//! status. Take a callback as a hint: ask
//! [`Client::signature_status`](crate::Client::signature_status) before acting on it,
//! and check the signers' signatures themselves if they matter.

use std::fmt;

use jiff::Timestamp;
use monobank_core::Result;
use monobank_core::webhook::InvalidBody;
use monobank_personal::Tin;
use serde::{Deserialize, Serialize};

use crate::access::lenient_time;
use crate::check::{self, invalid};
use crate::redact::{Initial, Redacted, UrlOrigin};

monobank_core::id_type! {
    /// The id of a signing request (`requestId`).
    #[doc(alias = "requestId")]
    pub struct SignatureRequestId;
}

monobank_core::string_enum! {
    /// The kind of a document (`type`).
    pub enum DocumentType {
        /// PDF.
        Pdf = "pdf",
        /// Word 97-2003.
        Doc = "doc",
        /// Word.
        Docx = "docx",
        /// OpenDocument text.
        Odt = "odt",
        /// JSON.
        Json = "json",
        /// XML.
        Xml = "xml",
        /// HTML.
        Html = "html",
        /// PNG image.
        Png = "png",
        /// JPEG image (`jpg`).
        Jpg = "jpg",
        /// JPEG image (`jpeg`).
        Jpeg = "jpeg",
        /// Anything else.
        Other = "other",
    }
}

monobank_core::string_enum! {
    /// How a document's hash was computed (`hashType`).
    pub enum HashType {
        /// ГОСТ 34.311-95; the bank's default when none is sent.
        Gost = "Gost",
        /// ДСТУ 7564:2014 Купина-256.
        Dstu256 = "Dstu256",
    }
}

monobank_core::string_enum! {
    /// The state of a document in a signing request (`status`).
    pub enum DocumentStatus {
        /// Waits for the client's signature.
        Pending = "pending",
        /// Signed.
        Signed = "signed",
        /// Cancelled (by the client, or with
        /// [`Client::cancel_signature`](crate::Client::cancel_signature)).
        Canceled = "canceled",
        /// The request's 3 days ran out.
        Expired = "expired",
    }
}

/// A document to sign (`KepSignDocument`).
///
/// The hash is hex of 32 bytes (64 digits), as ГОСТ 34.311-95 and Купина-256 give;
/// it is checked before sending.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use]
#[doc(alias = "KepSignDocument")]
pub struct Document {
    name: String,
    hash: String,
    #[serde(rename = "type")]
    doc_type: DocumentType,
    #[serde(skip_serializing_if = "Option::is_none")]
    hash_type: Option<HashType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<String>,
}

impl Document {
    /// A document with its name (`name`), hex hash (`hash`) and kind (`type`), all
    /// three required by the spec. The hash is ГОСТ 34.311-95 unless
    /// [`hash_type`](Self::hash_type) says otherwise.
    pub fn new(name: impl Into<String>, hash: impl Into<String>, doc_type: DocumentType) -> Self {
        Self {
            name: name.into(),
            hash: hash.into(),
            doc_type,
            hash_type: None,
            link: None,
        }
    }

    /// The hash algorithm (`hashType`).
    pub fn hash_type(mut self, hash_type: HashType) -> Self {
        self.hash_type = Some(hash_type);
        self
    }

    /// Where the client can read the document (`link`).
    pub fn link(mut self, link: impl Into<String>) -> Self {
        self.link = Some(link.into());
        self
    }

    fn check(&self) -> Result<()> {
        check::text(&self.name, "the document name", usize::MAX, true)?;
        if self.hash.len() != 64 || !self.hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("a document hash must be 64 hex digits (32 bytes)"));
        }
        if let Some(link) = &self.link {
            check::url(link, "the document link")?;
        }
        Ok(())
    }
}

/// A request to sign 1 to 10 documents (`KepSignRequest`), for
/// [`Client::create_signature`](crate::Client::create_signature).
///
/// ```
/// use monobank_corporate::signature::{Document, DocumentType, SignatureRequest};
///
/// let request = SignatureRequest::new([Document::new(
///     "Договір на поставку товарів",
///     "A421FD4D4AB19BE76EC02A0F84AC2379822943FE85EB6ED7F22B30F73CB9CAF9",
///     DocumentType::Pdf,
/// )
/// .link("https://example.com/agreement.pdf")])
/// .callback_url("https://example.com/monobank/kep")
/// .redirect_url("https://example.com/signed");
/// # let _ = request;
/// ```
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use]
#[doc(alias = "KepSignRequest")]
pub struct SignatureRequest {
    documents: Vec<Document>,
    #[serde(skip_serializing_if = "Option::is_none")]
    callback_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    redirect_url: Option<String>,
}

impl fmt::Debug for SignatureRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignatureRequest")
            .field("documents", &self.documents)
            .field("callback_url", &self.callback_url.as_deref().map(UrlOrigin))
            .field("redirect_url", &self.redirect_url.as_deref().map(UrlOrigin))
            .finish()
    }
}

impl SignatureRequest {
    /// A request for `documents` (1 to 10).
    pub fn new(documents: impl IntoIterator<Item = Document>) -> Self {
        Self {
            documents: documents.into_iter().collect(),
            callback_url: None,
            redirect_url: None,
        }
    }

    /// Where the bank POSTs the status when it changes (`callbackUrl`): `https`, with
    /// a host. Not authenticated: see the [module docs](self).
    #[doc(alias = "callbackUrl")]
    pub fn callback_url(mut self, url: impl Into<String>) -> Self {
        self.callback_url = Some(url.into());
        self
    }

    /// Where the client is sent after signing (`redirectUrl`).
    #[doc(alias = "redirectUrl")]
    pub fn redirect_url(mut self, url: impl Into<String>) -> Self {
        self.redirect_url = Some(url.into());
        self
    }

    pub(crate) fn check(&self) -> Result<()> {
        if !(1..=10).contains(&self.documents.len()) {
            return Err(invalid("a signing request has 1 to 10 documents"));
        }
        for document in &self.documents {
            document.check()?;
        }
        if let Some(url) = &self.callback_url {
            check::url(url, "the callback URL")?;
        }
        if let Some(url) = &self.redirect_url {
            check::url(url, "the redirect URL")?;
        }
        Ok(())
    }
}

/// A new signing request (`KepSignResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "KepSignResponse")]
pub struct SignatureCreated {
    /// The request's id (`requestId`), for its status and cancellation.
    pub request_id: SignatureRequestId,
    /// The link the client opens in the monobank app to sign (`deeplink`).
    pub deeplink: String,
}

/// A signing request's documents and their state (`KepSignStatus`): the answer of
/// [`Client::signature_status`](crate::Client::signature_status) and the body of the
/// callback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "KepSignStatus")]
pub struct SignatureStatus {
    /// The request's id (`requestId`).
    pub request_id: SignatureRequestId,
    /// The documents (`documents`).
    #[serde(default)]
    pub documents: Vec<SignedDocument>,
}

impl SignatureStatus {
    /// Whether every document is signed.
    #[must_use]
    pub fn is_signed(&self) -> bool {
        !self.documents.is_empty()
            && self
                .documents
                .iter()
                .all(|d| d.status == DocumentStatus::Signed)
    }

    /// Whether no document waits for a signature any more (signed, cancelled or
    /// expired): stop polling then.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.documents
            .iter()
            .all(|d| d.status != DocumentStatus::Pending)
    }
}

/// A document of a signing request with its state (`KepSignedDocument`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "KepSignedDocument")]
pub struct SignedDocument {
    /// The document's name (`name`).
    pub name: String,
    /// Its hash, hex (`hash`).
    pub hash: String,
    /// The hash algorithm (`hashType`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash_type: Option<HashType>,
    /// The kind of document (`type`).
    #[serde(rename = "type")]
    pub doc_type: DocumentType,
    /// Where it can be read (`link`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// Its state (`status`).
    pub status: DocumentStatus,
    /// Who signed it (`signers`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signers: Vec<Signer>,
}

/// Someone who signed a document (`KepDocumentSigner`). `Debug` shows the first letter
/// of the name and hides the taxpayer number and the signature.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "KepDocumentSigner")]
pub struct Signer {
    /// The signer's name (`name`).
    pub name: String,
    /// The signer's taxpayer number (`tin`, РНОКПП).
    pub tin: Tin,
    /// The certificate's serial number (`certSerial`).
    pub cert_serial: String,
    /// The signature, base64 (`signature`).
    pub signature: String,
    /// When it was signed (`date`, RFC 3339); `None` if the SDK could not read it.
    #[serde(
        default,
        deserialize_with = "lenient_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub date: Option<Timestamp>,
    /// The company the signer signed for (`company`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<String>,
    /// The company's EDRPOU code (`edrpou`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edrpou: Option<String>,
    /// The signer's position (`post`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post: Option<String>,
}

impl fmt::Debug for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signer")
            .field("name", &Initial(&self.name))
            .field("tin", &self.tin)
            .field("cert_serial", &self.cert_serial)
            .field("signature", &Redacted)
            .field("date", &self.date)
            .field("company", &self.company)
            .field("edrpou", &self.edrpou)
            .field("post", &self.post)
            .finish()
    }
}

/// Reads a monoКЕП callback's body: the same JSON as `GET /personal/signature/status`.
///
/// The callback is not authenticated (see the [module docs](self)): confirm with
/// [`Client::signature_status`](crate::Client::signature_status) before acting.
///
/// ```
/// use monobank_corporate::signature::{DocumentStatus, parse_callback};
///
/// let body = r#"{"requestId":"sGtN4FnxYORZQU5Me1HbYhQ","documents":[
///     {"hash":"a421","hashType":"Gost","link":"https://example.com/a.pdf",
///      "name":"Договір","status":"pending","type":"pdf"}]}"#;
/// let status = parse_callback(body.as_bytes())?;
/// assert_eq!(status.documents[0].status, DocumentStatus::Pending);
/// # Ok::<(), monobank_corporate::webhook::InvalidBody>(())
/// ```
///
/// # Errors
///
/// [`InvalidBody`] (answer 400) if the body is not that JSON; it never quotes the
/// body.
pub fn parse_callback(body: &[u8]) -> std::result::Result<SignatureStatus, InvalidBody> {
    serde_json::from_slice(body).map_err(InvalidBody::json)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The spec's `KepSignStatus` with its document and signer examples.
    pub(crate) const SPEC_STATUS: &str = r#"{
        "requestId": "sGtN4FnxYORZQU5Me1HbYhQ",
        "documents": [{
            "hash": "a421fd4d4ab19be76ec02a0f84ac2379822943fe85eb6ed7f22b30f73cb9caf9",
            "hashType": "Gost", "link": "https://example.com/agreement.pdf",
            "name": "Договір на поставку товарів", "status": "signed", "type": "pdf",
            "signers": [{"certSerial": "382367105294AF970400000058B38300BAE33C02",
                "company": "ТОВ \"Сорока\"", "date": "2025-01-21T18:15:00Z",
                "edrpou": "12345678", "name": "Шевченко Роман Петрович",
                "post": "Директор",
                "signature": "MIIJQwIBADANBgkqhkiG9w0BAQEFAASCCS0wggkpAgEAAoICAQD...",
                "tin": "1234567890"}]
        }]
    }"#;

    const HASH: &str = "A421FD4D4AB19BE76EC02A0F84AC2379822943FE85EB6ED7F22B30F73CB9CAF9";

    #[test]
    fn decodes_the_spec_example() {
        let status: SignatureStatus = serde_json::from_str(SPEC_STATUS).unwrap();
        assert!(status.is_signed() && status.is_finished());
        let signer = &status.documents[0].signers[0];
        assert_eq!(signer.date, Some("2025-01-21T18:15:00Z".parse().unwrap()));
        let debug = format!("{status:?}");
        for hidden in ["Шевченко", "1234567890", "MIIJQw"] {
            assert!(!debug.contains(hidden), "{hidden}: {debug}");
        }
        assert_eq!(parse_callback(SPEC_STATUS.as_bytes()).unwrap(), status);
        let err = parse_callback(br#"{"tin":"1234567890""#).unwrap_err();
        assert!(!format!("{err} {err:?}").contains("1234567890"));
    }

    #[test]
    fn checks_the_request() {
        let doc = || Document::new("Договір", HASH, DocumentType::Pdf);
        assert!(SignatureRequest::new([doc()]).check().is_ok());
        assert!(SignatureRequest::new([]).check().is_err());
        assert!(
            SignatureRequest::new(std::iter::repeat_n(doc(), 11))
                .check()
                .is_err()
        );
        assert!(
            SignatureRequest::new([Document::new("a", "abc", DocumentType::Pdf)])
                .check()
                .is_err()
        );
        assert!(
            SignatureRequest::new([Document::new("", HASH, DocumentType::Pdf)])
                .check()
                .is_err()
        );
        assert!(
            SignatureRequest::new([doc()])
                .callback_url("http://example.com/kep")
                .check()
                .is_err()
        );
        assert!(
            SignatureRequest::new([doc().link("ftp://x/")])
                .check()
                .is_err()
        );
    }
}

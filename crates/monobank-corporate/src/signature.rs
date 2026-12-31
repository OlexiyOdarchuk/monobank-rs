//! monoКЕП: asking a client to sign documents with their qualified electronic signature
//! in the monobank app.
//!
//! 1. Hash each document with ДСТУ 7564 Купина-256 (the [`HashType`] a [`Document`]
//!    sends unless you pick another) and make a [`SignatureRequest`]; [`Client::create_signature`](crate::LinkClient::create_signature)
//!    (`POST /personal/signature/create`) returns a deeplink for the client.
//! 2. The client opens it and signs in the app, by hand (there is no signing without
//!    them). The request lives 3 days.
//! 3. [`Client::signature_status`](crate::LinkClient::signature_status)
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
//! [`parse_callback`] reads it into a [`SignatureCallback`], which gives the request's
//! id and keeps the rest behind [`unverified_status`](SignatureCallback::unverified_status).
//!
//! **The callback is not authenticated.** The spec no longer lists `X-Key-Id` or
//! `X-Sign` for this callback. Monobank staff confirmed on 2026-12-14 that the
//! signatures are in the body. Anyone who learns the URL can post a made-up
//! status. Take a callback as a hint: ask
//! [`Client::signature_status`](crate::LinkClient::signature_status) before acting on it,
//! and check the signers' signatures themselves if they matter.

use core::fmt;

use jiff::Timestamp;
use monobank_core::Result;
use monobank_core::webhook::InvalidBody;
use monobank_personal::Tin;
use serde::{Deserialize, Serialize};

use crate::access::lenient_time;
use crate::check::{self, invalid};
use crate::prelude::*;
use crate::redact::{Initial, UrlOrigin, redact_opt};
use crate::wire::{
    filled, not_blank, null_as_default, optional_tin, readable, readable_or_default,
};

monobank_core::id_type! {
    #[no_debug]
    /// The id of a signing request (`requestId`).
    ///
    /// It names one person's documents, so `Debug` shows only its last 4 characters,
    /// as [`RequestId`](crate::RequestId) does.
    #[doc(alias = "requestId")]
    pub struct SignatureRequestId;
}

impl fmt::Debug for SignatureRequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.as_str().chars().count();
        if count <= 8 {
            return f.write_str("SignatureRequestId(***)");
        }
        let tail: String = self.as_str().chars().skip(count - 4).collect();
        write!(f, "SignatureRequestId(***{tail})")
    }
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
        /// ГОСТ 34.311-95. Deprecated by the bank, which still assumes it when
        /// `hashType` is missing; the SDK sends it only when you pick it.
        Gost = "Gost",
        /// ДСТУ 7564:2014 Купина-256. What [`Document::new`] sends.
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
        /// [`Client::cancel_signature`](crate::LinkClient::cancel_signature)).
        Canceled = "canceled",
        /// The request's 3 days ran out.
        Expired = "expired",
    }
}

/// A document to sign (`KepSignDocument`).
///
/// The hash is hex, checked before sending: 32 bytes (64 digits) for
/// [`HashType::Dstu256`] and [`HashType::Gost`], which give that many; for another
/// type ([`HashType::Unknown`]) any length but none. `Debug` shows only the origin of the link.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[must_use]
#[doc(alias = "KepSignDocument")]
pub struct Document {
    name: String,
    hash: String,
    #[serde(rename = "type")]
    doc_type: DocumentType,
    hash_type: HashType,
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<String>,
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("name", &Initial(&self.name))
            .field("hash", &self.hash)
            .field("doc_type", &self.doc_type)
            .field("hash_type", &self.hash_type)
            .field("link", &self.link.as_deref().map(UrlOrigin))
            .finish()
    }
}

impl Document {
    /// A document with its name (`name`), hex hash (`hash`) and kind (`type`), all
    /// three required by the spec. It sends `hashType` [`HashType::Dstu256`] unless
    /// [`hash_type`](Self::hash_type) picks another: without the field the bank would
    /// assume the deprecated ГОСТ 34.311-95.
    pub fn new(name: impl Into<String>, hash: impl Into<String>, doc_type: DocumentType) -> Self {
        Self {
            name: name.into(),
            hash: hash.into(),
            doc_type,
            hash_type: HashType::Dstu256,
            link: None,
        }
    }

    /// The hash algorithm (`hashType`), [`HashType::Dstu256`] by default.
    pub fn hash_type(mut self, hash_type: HashType) -> Self {
        self.hash_type = hash_type;
        self
    }

    /// Where the client can read the document (`link`).
    pub fn link(mut self, link: impl Into<String>) -> Self {
        self.link = Some(link.into());
        self
    }

    fn check(&self) -> Result<()> {
        check::text(&self.name, "the document name", usize::MAX, true)?;
        if monobank_core::is_blank(self.doc_type.as_str()) {
            return Err(invalid("a document type is empty or blank"));
        }
        let hex = !self.hash.is_empty() && self.hash.bytes().all(|b| b.is_ascii_hexdigit());
        let kind = self.hash_type.as_str();
        // The bank takes a request without a type for the obsolete Gost.
        if kind.is_empty() || kind.trim() != kind {
            return Err(invalid(
                "a document hash type is empty or has spaces at its ends",
            ));
        }
        let known = ["Dstu256", "Gost"]
            .iter()
            .any(|name| kind.eq_ignore_ascii_case(name));
        if known && !(hex && self.hash.len() == 64) {
            return Err(invalid("a document hash must be 64 hex digits (32 bytes)"));
        }
        if !hex {
            return Err(invalid("a document hash must be hex"));
        }
        if let Some(link) = &self.link {
            check::url(link, "the document link")?;
        }
        Ok(())
    }
}

/// A request to sign 1 to 10 documents (`KepSignRequest`), for
/// [`Client::create_signature`](crate::LinkClient::create_signature).
///
/// ```
/// use monobank_corporate::signature::{Document, DocumentType, SignatureRequest};
///
/// // A Купина-256 hash: `hashType` Dstu256 is the default.
/// let request = SignatureRequest::new([Document::new(
///     "Договір на поставку товарів",
///     "DE50349D679C55142B182DF0145D0B6EF6EF9879FB79B23D5D598CEB2E50643A",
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
    /// a host, sent as written (no spaces, line breaks, backslashes or `https:host`).
    /// Not authenticated: see the [module docs](self).
    #[doc(alias = "callbackUrl")]
    pub fn callback_url(mut self, url: impl Into<String>) -> Self {
        self.callback_url = Some(url.into());
        self
    }

    /// Where the client is sent after signing (`redirectUrl`): `https`, with a host,
    /// without a user name, password or fragment, or an application's own scheme
    /// (`myapp://auth/done`, `com.example.app:/done`) to come back to the app. `http`,
    /// `javascript`, `data`, `file`, `blob`, `vbscript`, `about`, `filesystem`,
    /// `view-source`, `jar`, `feed`, `content` and `intent` are refused, also right
    /// after an application's own scheme (`myapp:javascript:`), as are spaces, control
    /// and invisible characters and backslashes.
    ///
    /// Any application on the phone can register the same scheme and receive the
    /// redirect, or open it without any signing. Do not take the redirect for a
    /// signature: ask the bank with
    /// [`Client::signature_status`](crate::LinkClient::signature_status).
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
            check::redirect_url(url, "the redirect URL")?;
        }
        Ok(())
    }
}

/// A new signing request (`KepSignResponse`). `Debug` shows only the origin of the
/// deeplink.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "KepSignResponse")]
pub struct SignatureCreated {
    /// The request's id (`requestId`), for its status and cancellation.
    #[serde(deserialize_with = "not_blank")]
    pub request_id: SignatureRequestId,
    /// The link the client opens in the monobank app to sign (`deeplink`).
    #[serde(deserialize_with = "not_blank")]
    pub deeplink: String,
}

impl fmt::Debug for SignatureCreated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignatureCreated")
            .field("request_id", &self.request_id)
            .field("deeplink", &UrlOrigin(&self.deeplink))
            .finish()
    }
}

/// A signing request's documents and their state (`KepSignStatus`): the answer of
/// [`Client::signature_status`](crate::LinkClient::signature_status). The callback's body
/// has the same shape, but comes as a [`SignatureCallback`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "KepSignStatus")]
pub struct SignatureStatus {
    /// The request's id (`requestId`).
    #[serde(deserialize_with = "not_blank")]
    pub request_id: SignatureRequestId,
    /// The documents (`documents`).
    #[serde(default, deserialize_with = "null_as_default")]
    pub documents: Vec<SignedDocument>,
}

impl SignatureStatus {
    /// Whether the bank says that every document is signed. False too if a signer it lists
    /// has no taxpayer number or no signature: such a document cannot be checked.
    ///
    /// The SDK verifies no signature, and does not know what you asked for. Before you rely
    /// on the documents, compare with your request that they are all here, each with its
    /// [`hash`](SignedDocument::hash) (in any letter case) and signed by whom you expect
    /// ([`Signer::tin`]), and check each [`Signer::signature`] over the document yourself.
    #[must_use]
    pub fn is_signed(&self) -> bool {
        !self.documents.is_empty()
            && self.documents.iter().all(|d| {
                d.status == DocumentStatus::Signed && d.signers.iter().all(Signer::is_whole)
            })
    }

    /// Whether every document is signed, cancelled or expired: stop polling then. False
    /// when there are no documents, and while a status is one the SDK does not know
    /// ([`DocumentStatus::Unknown`]), which may still change.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        !self.documents.is_empty()
            && self.documents.iter().all(|d| {
                matches!(
                    d.status,
                    DocumentStatus::Signed | DocumentStatus::Canceled | DocumentStatus::Expired
                )
            })
    }
}

/// The status of a document the bank gave none for.
fn no_status() -> DocumentStatus {
    DocumentStatus::Unknown(String::new())
}

/// `null` is no status, as a missing field is.
fn status_or_none<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> core::result::Result<DocumentStatus, D::Error> {
    Ok(Option::<DocumentStatus>::deserialize(deserializer)?.unwrap_or_else(no_status))
}

/// A document of a signing request with its state (`KepSignedDocument`). A field that the
/// answer leaves out, or that cannot be read, is `None` (an empty name). `Debug` shows only
/// the origin of the link.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "KepSignedDocument")]
pub struct SignedDocument {
    /// The document's name (`name`); empty if the answer has none.
    #[serde(default, deserialize_with = "readable_or_default")]
    pub name: String,
    /// Its hash, hex (`hash`). `None` if the answer has none: then nothing shows which
    /// document it is.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub hash: Option<String>,
    /// The hash algorithm (`hashType`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub hash_type: Option<HashType>,
    /// The kind of document (`type`).
    #[serde(
        rename = "type",
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub doc_type: Option<DocumentType>,
    /// Where it can be read (`link`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub link: Option<String>,
    /// Its state (`status`). A document the bank gave without one has
    /// [`DocumentStatus::Unknown`] with no text: it is not signed or finished, and the
    /// other documents are read all the same.
    #[serde(default = "no_status", deserialize_with = "status_or_none")]
    pub status: DocumentStatus,
    /// Who signed it (`signers`).
    #[serde(
        default,
        deserialize_with = "null_as_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub signers: Vec<Signer>,
}

impl fmt::Debug for SignedDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedDocument")
            .field("name", &Initial(&self.name))
            .field("hash", &self.hash)
            .field("hash_type", &self.hash_type)
            .field("doc_type", &self.doc_type)
            .field("link", &self.link.as_deref().map(UrlOrigin))
            .field("status", &self.status)
            .field("signers", &self.signers)
            .finish()
    }
}

/// Someone who signed a document (`KepDocumentSigner`). `Debug` shows the first letter
/// of the name and hides the taxpayer number, the certificate's serial number and the
/// signature.
///
/// A field that the answer leaves out, or that cannot be read, is `None` (an empty name).
/// Without [`tin`](Self::tin) or [`signature`](Self::signature) the document is not
/// [signed](SignatureStatus::is_signed).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "KepDocumentSigner")]
pub struct Signer {
    /// The signer's name (`name`); empty if the answer has none.
    #[serde(default, deserialize_with = "readable_or_default")]
    pub name: String,
    /// The signer's taxpayer number (`tin`, РНОКПП). The spec types it as a string; a
    /// number is read too. `None` if the answer has none: then nothing shows who signed.
    #[serde(
        default,
        deserialize_with = "optional_tin",
        skip_serializing_if = "Option::is_none"
    )]
    pub tin: Option<Tin>,
    /// The certificate's serial number (`certSerial`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub cert_serial: Option<String>,
    /// The signature, base64 (`signature`). `None` if the answer has none: then there is
    /// nothing to check.
    #[serde(
        default,
        deserialize_with = "filled",
        skip_serializing_if = "Option::is_none"
    )]
    pub signature: Option<String>,
    /// When it was signed (`date`, RFC 3339); `None` if the SDK could not read it.
    #[serde(
        default,
        deserialize_with = "lenient_time",
        skip_serializing_if = "Option::is_none"
    )]
    pub date: Option<Timestamp>,
    /// The company the signer signed for (`company`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub company: Option<String>,
    /// The company's EDRPOU code (`edrpou`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub edrpou: Option<String>,
    /// The signer's position (`post`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub post: Option<String>,
}

impl Signer {
    /// Whether it says who signed and with what.
    fn is_whole(&self) -> bool {
        self.tin.is_some() && self.signature.is_some()
    }
}

impl fmt::Debug for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signer")
            .field("name", &Initial(&self.name))
            .field("tin", &self.tin)
            .field("cert_serial", &redact_opt(self.cert_serial.as_ref()))
            .field("signature", &redact_opt(self.signature.as_ref()))
            .field("date", &self.date)
            // A signer's company can be their own sole proprietorship.
            .field("company", &self.company.as_deref().map(Initial))
            .field("edrpou", &redact_opt(self.edrpou.as_ref()))
            .field("post", &redact_opt(self.post.as_ref()))
            .finish()
    }
}

/// A monoКЕП callback as it came: anyone who knows the URL can send one.
///
/// It gives the [`request_id`](Self::request_id) to ask
/// [`Client::signature_status`](crate::LinkClient::signature_status) with; act on that
/// answer. What the callback says about the documents is behind
/// [`unverified_status`](Self::unverified_status), for logging or a quick hint. `Debug`
/// masks it as [`SignatureStatus`] does.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub struct SignatureCallback {
    status: SignatureStatus,
}

impl SignatureCallback {
    /// The signing request the callback is about (`requestId`).
    #[must_use]
    pub fn request_id(&self) -> &SignatureRequestId {
        &self.status.request_id
    }

    /// The body as sent, not checked: it may be made up. Do not act on it; ask
    /// [`Client::signature_status`](crate::LinkClient::signature_status).
    #[must_use]
    pub fn unverified_status(&self) -> &SignatureStatus {
        &self.status
    }
}

/// Reads a monoКЕП callback's body: the same JSON as `GET /personal/signature/status`.
///
/// The callback is not authenticated (see the [module docs](self)): take its request
/// id and ask the bank.
///
#[cfg_attr(feature = "tokio", doc = "```no_run")]
#[cfg_attr(not(feature = "tokio"), doc = "```ignore")]
/// use monobank_corporate::Client;
/// use monobank_corporate::signature::parse_callback;
///
/// # async fn on_callback(client: Client, body: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
/// let callback = parse_callback(body)?; // answer 400 if this fails
/// let status = client.signature_status(callback.request_id()).await?;
/// if status.is_signed() {
///     // The bank says so, not the callback. Compare the hashes and the signers with
///     // what you asked for.
/// }
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// [`InvalidBody`] (answer 400) if the body is not that JSON; it never quotes the
/// body.
pub fn parse_callback(body: &[u8]) -> core::result::Result<SignatureCallback, InvalidBody> {
    let status = serde_json::from_slice(body).map_err(InvalidBody::json)?;
    Ok(SignatureCallback { status })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The spec's `KepSignStatus` with its document and signer examples.
    pub(crate) const SPEC_STATUS: &str = r#"{
        "requestId": "sGtN4FnxYORZQU5Me1HbYhQ",
        "documents": [{
            "hash": "de50349d679c55142b182df0145d0b6ef6ef9879fb79b23d5d598ceb2e50643a",
            "hashType": "Dstu256", "link": "https://example.com/agreement.pdf",
            "name": "Договір на поставку товарів", "status": "signed", "type": "pdf",
            "signers": [{"certSerial": "382367105294AF970400000058B38300BAE33C02",
                "company": "ТОВ \"Сорока\"", "date": "2025-01-21T18:15:00Z",
                "edrpou": "12345678", "name": "Шевченко Роман Петрович",
                "post": "Директор",
                "signature": "MIIJQwIBADANBgkqhkiG9w0BAQEFAASCCS0wggkpAgEAAoICAQD...",
                "tin": "1234567890"}]
        }]
    }"#;

    const HASH: &str = "DE50349D679C55142B182DF0145D0B6EF6EF9879FB79B23D5D598CEB2E50643A";

    #[test]
    fn decodes_the_spec_example() {
        let status: SignatureStatus = serde_json::from_str(SPEC_STATUS).unwrap();
        assert!(status.is_signed() && status.is_finished());
        let signer = &status.documents[0].signers[0];
        assert_eq!(signer.date, Some("2025-01-21T18:15:00Z".parse().unwrap()));
        let debug = format!("{status:?}");
        for hidden in [
            "Шевченко",
            "1234567890",
            "MIIJQw",
            "382367105294AF",
            "agreement.pdf",
        ] {
            assert!(!debug.contains(hidden), "{hidden}: {debug}");
        }
        let callback = parse_callback(SPEC_STATUS.as_bytes()).unwrap();
        assert_eq!(callback.request_id().as_str(), "sGtN4FnxYORZQU5Me1HbYhQ");
        assert_eq!(callback.unverified_status(), &status);
        assert!(!format!("{callback:?}").contains("Шевченко"));
        let err = parse_callback(br#"{"tin":"1234567890""#).unwrap_err();
        assert!(!format!("{err} {err:?}").contains("1234567890"));
    }

    #[test]
    fn no_documents_is_neither_signed_nor_finished() {
        let empty: SignatureStatus = serde_json::from_str(r#"{"requestId":"x"}"#).unwrap();
        assert!(!empty.is_signed() && !empty.is_finished());
    }

    #[test]
    #[cfg(feature = "std")]
    fn links_show_only_their_origin() {
        let created: SignatureCreated = serde_json::from_str(
            r#"{"deeplink":"https://mbnk.app/sign/sGtN4FnxYORZQU5Me1HbYhQ","requestId":"r"}"#,
        )
        .unwrap();
        let debug = format!("{created:?}");
        assert!(
            debug.contains("mbnk.app") && !debug.contains("/sign/"),
            "{debug}"
        );
        let document = Document::new("a", HASH, DocumentType::Pdf).link("https://x.ua/secret.pdf");
        assert!(!format!("{document:?}").contains("secret"));
    }

    #[test]
    fn checks_the_request() {
        let doc = || Document::new("Договір", HASH, DocumentType::Pdf);
        assert!(SignatureRequest::new([doc()]).check().is_ok());
        assert!(SignatureRequest::new([]).check().is_err());
        assert!(
            SignatureRequest::new(core::iter::repeat_n(doc(), 11))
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

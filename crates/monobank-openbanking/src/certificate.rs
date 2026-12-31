//! The test-certificate desk: apply for a test QWAC for the stage, then fetch it.
//!
//! The desk is the one part of the API without a client certificate (it is how you
//! get one) and it lives on its own host, `https://ob-ext.mono.st4g3.com/ext`, so it
//! has its own client, [`CertificateDesk`](LinkDesk). From the spec: an operator checks each
//! application by hand; the certificate has the PSD2 roles `PSP_AI` and `PSP_PI`, is
//! valid for two years and works on [`Environment::Stage`](crate::Environment::Stage),
//! whose test account is `UA973220010000026204373247216` (UAH).
//!
//! 1. Make an ECDSA key and a CSR (the spec requires ECDSA), for example
//!    `openssl ecparam -name prime256v1 -genkey -noout -out qwac.key` and
//!    `openssl req -new -key qwac.key -out qwac.csr -subj "/CN=…"`.
//! 2. [`CertificateDesk::request_certificate`](LinkDesk::request_certificate) with your organisation's details.
//! 3. Poll [`CertificateDesk::certificate_status`](LinkDesk::certificate_status) with the same CSR until it is
//!    approved; [`CertificateStatus::certificate_pem`] is the certificate for
//!    `ClientBuilder::identity`.

use core::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_core::{ApiRequest, Call, InvalidRequest, Result, RetryClass, StatusCode};
#[cfg(feature = "tokio")]
use monobank_core::{Transport, TransportBuilder};
use serde::{Deserialize, Deserializer, Serialize};

#[cfg(feature = "blocking")]
use crate::blocking;
use crate::prelude::*;

use crate::common::{Initial, Redacted, blank_as_none, max_chars, redact_opt, require};

/// The desk's host, `/ext` included: the third server of the spec.
pub const CERTIFICATE_DESK_URL: &str = "https://ob-ext.mono.st4g3.com/ext";

const CERT_REQUEST: &str = "/test-integration/cert-request";
const CERT_REQUEST_STATUS: &str = "/test-integration/cert-request/status";

/// A certificate signing request as the desk takes it (`csrPem`): the PEM text,
/// base64-encoded once more.
///
/// Only a certificate signing request is accepted: exactly one PEM block of the type
/// `CERTIFICATE REQUEST` (or `NEW CERTIFICATE REQUEST`, which older tools write) with
/// base64 inside and nothing but whitespace around it. What is accepted goes out
/// exactly as given.
///
/// The desk finds an application by this exact text, so keep it.
#[derive(Clone, PartialEq, Eq, Hash)]
#[doc(alias = "csrPem")]
pub struct Csr(String);

impl fmt::Debug for Csr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Csr(<{} characters>)", self.0.len())
    }
}

impl Csr {
    /// The CSR from its PEM text (`-----BEGIN CERTIFICATE REQUEST-----...`), as
    /// `openssl req -new` writes it: the SDK base64-encodes it.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest): the text is not one PEM
    /// block labelled as a certificate signing request, with base64 inside. The error
    /// never quotes the text.
    pub fn from_pem(pem: &str) -> Result<Self> {
        check_request(pem.as_bytes())?;
        Ok(Self(STANDARD.encode(pem.as_bytes())))
    }

    /// The CSR as the desk takes it: PEM text already base64-encoded
    /// (`LS0tLS1CRUdJTi...`), which may be wrapped into lines.
    ///
    /// # Errors
    ///
    /// As [`from_pem`](Self::from_pem), for the PEM text inside; also for text that is
    /// not base64.
    pub fn from_base64(text: impl Into<String>) -> Result<Self> {
        let text = text.into();
        let pem = decode_base64(text.as_bytes()).ok_or_else(not_a_request)?;
        check_request(&pem)?;
        Ok(Self(text))
    }

    /// The text sent as `csrPem`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The base64 `text` decoded, ASCII whitespace ignored.
fn decode_base64(text: &[u8]) -> Option<Vec<u8>> {
    let compact: Vec<u8> = text
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    STANDARD.decode(compact).ok()
}

const NOT_A_REQUEST: &str =
    "the text is not one PEM block labelled as a certificate signing request, with base64 inside";

fn not_a_request() -> monobank_core::Error {
    InvalidRequest::new(NOT_A_REQUEST).into()
}

/// Refuses all but one PEM block of a certificate signing request.
fn check_request(pem: &[u8]) -> Result<()> {
    const LABELS: [&str; 2] = ["CERTIFICATE REQUEST", "NEW CERTIFICATE REQUEST"];
    let inside = |label: &str| {
        pem.trim_ascii()
            .strip_prefix(format!("-----BEGIN {label}-----").as_bytes())?
            .strip_suffix(format!("-----END {label}-----").as_bytes())
    };
    let body = LABELS
        .iter()
        .find_map(|label| inside(label))
        .ok_or_else(not_a_request)?;
    // The lines of the block: the body starts and ends at a line break, and another
    // block's lines are not base64.
    let lines = body.starts_with(b"\n") || body.starts_with(b"\r\n");
    if !(lines && body.ends_with(b"\n")) || !decode_base64(body).is_some_and(|der| !der.is_empty())
    {
        return Err(not_a_request());
    }
    Ok(())
}

/// An application for a test certificate: what
/// [`CertificateDesk::request_certificate`](LinkDesk::request_certificate) sends.
///
/// A person reads it. The spec requires every field, so each setter must be called:
/// [`request_certificate`](LinkDesk::request_certificate) refuses an application with an
/// empty one before sending, and names it. `Debug` masks the contact person, phone and e-mail.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[must_use]
pub struct CertificateRequest {
    organization: String,
    #[serde(rename = "contactPerson")]
    contact_person: String,
    phone: String,
    email: String,
    description: String,
    edrpou: String,
    #[serde(rename = "csrPem")]
    csr: String,
}

impl fmt::Debug for CertificateRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertificateRequest")
            // The applicant can be a sole trader: the name and code are then a person's.
            .field("organization", &Initial(&self.organization))
            .field("contact_person", &Initial(&self.contact_person))
            .field("phone", &Redacted)
            .field("email", &Redacted)
            .field("description_len", &self.description.chars().count())
            .field("edrpou", &Redacted)
            .field("csr_len", &self.csr.len())
            .finish()
    }
}

impl CertificateRequest {
    /// An application with the `csr` (`csrPem`). The six texts are set by name, as nothing
    /// else would tell a phone from a code: call every setter.
    pub fn new(csr: &Csr) -> Self {
        Self {
            organization: String::new(),
            contact_person: String::new(),
            phone: String::new(),
            email: String::new(),
            description: String::new(),
            edrpou: String::new(),
            csr: csr.0.clone(),
        }
    }

    /// The organisation (`organization`, at most 500 characters).
    pub fn organization(mut self, organization: impl Into<String>) -> Self {
        self.organization = organization.into();
        self
    }

    /// The contact person (`contactPerson`, at most 200 characters).
    pub fn contact_person(mut self, contact_person: impl Into<String>) -> Self {
        self.contact_person = contact_person.into();
        self
    }

    /// The contact person's phone (`phone`, at most 50 characters).
    pub fn phone(mut self, phone: impl Into<String>) -> Self {
        self.phone = phone.into();
        self
    }

    /// The contact person's e-mail (`email`, at most 200 characters).
    pub fn email(mut self, email: impl Into<String>) -> Self {
        self.email = email.into();
        self
    }

    /// What you will do with the API (`description`, at most 2000 characters).
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// The organisation's ЄДРПОУ code (`edrpou`, at most 10 characters).
    pub fn edrpou(mut self, edrpou: impl Into<String>) -> Self {
        self.edrpou = edrpou.into();
        self
    }

    fn check(&self) -> Result<()> {
        for (value, max, empty, long) in [
            (
                &self.organization,
                500,
                "the organization is empty",
                "the organization is longer than 500 characters",
            ),
            (
                &self.contact_person,
                200,
                "the contact person is empty",
                "the contact person is longer than 200 characters",
            ),
            (
                &self.phone,
                50,
                "the phone is empty",
                "the phone is longer than 50 characters",
            ),
            (
                &self.email,
                200,
                "the e-mail is empty",
                "the e-mail is longer than 200 characters",
            ),
            (
                &self.description,
                2000,
                "the description is empty",
                "the description is longer than 2000 characters",
            ),
            (
                &self.edrpou,
                10,
                "the EDRPOU code is empty",
                "the EDRPOU code is longer than 10 characters",
            ),
        ] {
            require(value, empty)?;
            max_chars(value, max, long)?;
        }
        Ok(())
    }
}

monobank_core::string_enum! {
    /// Where an application is (`status`).
    #[doc(alias = "status")]
    pub enum ApplicationStatus {
        /// Waiting for the operator.
        Pending = "pending",
        /// Issued: the certificate is in the answer.
        Approved = "approved",
        /// Refused: the reason is in the answer.
        Rejected = "rejected",
    }
}

#[derive(Deserialize)]
pub(crate) struct CreatedBody {
    #[serde(default, deserialize_with = "blank_as_none")]
    status: Option<ApplicationStatus>,
}

/// An application as the desk has it: what
/// [`CertificateDesk::certificate_status`](LinkDesk::certificate_status) returns. `Debug`
/// hides the certificate and the reason of a refusal.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CertificateStatus {
    /// Where it is (`status`).
    pub status: ApplicationStatus,
    /// The issued certificate, when [`Approved`](ApplicationStatus::Approved)
    /// (`certificate`), exactly as sent; see [`certificate_pem`](Self::certificate_pem).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate: Option<String>,
    /// Why it was refused, when [`Rejected`](ApplicationStatus::Rejected)
    /// (`rejectReason`).
    #[serde(
        rename = "rejectReason",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub reject_reason: Option<String>,
}

/// The answer of the status call: an approved application must have its certificate.
struct Answered(CertificateStatus);

impl<'de> Deserialize<'de> for Answered {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> core::result::Result<Self, D::Error> {
        let status = CertificateStatus::deserialize(deserializer)?;
        let certificate = status.certificate.as_deref().unwrap_or_default();
        if status.status == ApplicationStatus::Approved && certificate.trim().is_empty() {
            return Err(serde::de::Error::custom("approved without a certificate"));
        }
        Ok(Self(status))
    }
}

impl fmt::Debug for CertificateStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CertificateStatus")
            .field("status", &self.status)
            // A certificate names its holder; it is long and not for a log anyway.
            .field("certificate", &redact_opt(self.certificate.as_ref()))
            // An operator's free text about the applicant.
            .field("reject_reason", &redact_opt(self.reject_reason.as_ref()))
            .finish()
    }
}

impl CertificateStatus {
    /// The issued certificate as PEM text, ready for
    /// `ClientBuilder::identity`.
    ///
    /// The spec says the certificate is PEM, but its example (`LS0tLS1CRUd...`) is PEM
    /// encoded in base64, like `csrPem`. Both are read: PEM as it is, base64 decoded
    /// once. `None` if there is no certificate or it is neither.
    #[must_use]
    pub fn certificate_pem(&self) -> Option<String> {
        const BEGIN: &str = "-----BEGIN";
        let text = self.certificate.as_deref()?.trim();
        if text.starts_with(BEGIN) {
            return Some(text.to_owned());
        }
        let compact: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        let decoded = String::from_utf8(STANDARD.decode(compact).ok()?).ok()?;
        decoded.trim_start().starts_with(BEGIN).then_some(decoded)
    }
}

/// A client for the test-certificate desk (`https://ob-ext.mono.st4g3.com/ext`). It
/// needs no certificate: it is where you get one. See the [module docs](self).
///
/// ```no_run
/// use monobank_openbanking::{CertificateDesk, CertificateRequest, Csr};
///
/// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
/// let csr = Csr::from_pem(&std::fs::read_to_string("qwac.csr")?)?;
/// let desk = CertificateDesk::new();
/// let application = CertificateRequest::new(&csr)
///     .organization("ТОВ \"Фінтех Сервіс\"")
///     .contact_person("Іваненко Іван Іванович")
///     .phone("+380501234567")
///     .email("test@example.com")
///     .description("Агрегація рахунків для бухгалтерії")
///     .edrpou("12345678");
/// desk.request_certificate(&application).await?;
///
/// // Later, with the same CSR:
/// let status = desk.certificate_status(&csr).await?;
/// if let Some(pem) = status.certificate_pem() {
///     std::fs::write("qwac.pem", pem)?;
/// }
/// # Ok(())
/// # }
/// ```
#[cfg(feature = "tokio")]
#[derive(Debug, Clone)]
pub struct CertificateDesk {
    transport: Transport,
}

#[cfg(feature = "tokio")]
impl Default for CertificateDesk {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "tokio")]
impl CertificateDesk {
    /// A client of the desk with the defaults. Never fails and does no I/O.
    #[must_use]
    pub fn new() -> Self {
        Self {
            transport: Transport::new(CERTIFICATE_DESK_URL),
        }
    }

    /// A builder to change the defaults: timeouts, a proxy, a test server, retries.
    pub fn builder() -> CertificateDeskBuilder {
        CertificateDeskBuilder {
            transport: Transport::builder(CERTIFICATE_DESK_URL),
        }
    }

    /// Runs a call of [`calls`](crate::calls) through the transport. The desk takes no
    /// credentials and no `X-Request-ID`.
    pub(crate) async fn send<T>(&self, call: Call<T>) -> Result<T> {
        self.transport
            .execute_call(call, &monobank_core::NoAuth)
            .await
    }
}

// Where the docs link a desk method: the async desk when it is built, else the
// blocking one, else the pure call.
#[cfg(not(any(feature = "tokio", feature = "blocking")))]
#[allow(unused_imports, reason = "only doc links use it")]
use crate::calls as LinkDesk;
#[cfg(feature = "tokio")]
#[allow(unused_imports, reason = "only doc links use it")]
use CertificateDesk as LinkDesk;
#[cfg(all(not(feature = "tokio"), feature = "blocking"))]
#[allow(unused_imports, reason = "only doc links use it")]
use blocking::CertificateDesk as LinkDesk;

monobank_core::endpoints! {
    /// The pure forms of the desk's calls, gathered in [`calls`](crate::calls).
    pub(crate) mod desk_calls;
    #[cfg(feature = "tokio")]
    impl CertificateDesk via send;
    impl blocking::CertificateDesk via send;

    /// Applies for a test certificate.
    ///
    /// `POST /test-integration/cert-request`, answered `201 Created`.
    /// [Official docs](https://ob.mono.bank/#tag/Testova-integraciya/paths/~1test-integration~1cert-request/post).
    ///
    /// Returns the application's state, [`ApplicationStatus::Pending`] for a new one
    /// (`None` if the desk answered without one). Sent once. The desk limits requests:
    /// on HTTP 429 wait, do not repeat at once.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 429 (too many requests:
    ///   [`ApiError::is_rate_limited`](crate::ApiError::is_rate_limited)), 500. After a
    ///   a 3xx, 408, a 5xx, or a success other than 201, the application may have been made (the
    ///   error's text says so): check with
    ///   [`certificate_status`](LinkDesk::certificate_status) before applying again.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest), nothing sent: an
    ///   empty field, or one longer than the spec allows.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; check with
    ///   [`certificate_status`](LinkDesk::certificate_status) before applying again.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): made, but the answer
    ///   cannot be read; check as above.
    #[doc(alias = "/test-integration/cert-request")]
    pub fn request_certificate(&self, request: &CertificateRequest) -> Option<ApplicationStatus> {
        request.check()?;
        let call = ApiRequest::post(CERT_REQUEST)
            .json(request)?
            .expect(&[StatusCode::CREATED])
            .changes_state(
                "the application may have been made: check certificate_status with the same \
                 CSR before you apply again",
            );
        Call::<Option<CreatedBody>>::json(call).map(|body| body.and_then(|b| b.status))
    }

    /// The state of an application, with the certificate once it is approved.
    ///
    /// `POST /test-integration/cert-request/status`, with the CSR of the application.
    /// [Official docs](https://ob.mono.bank/#tag/Testova-integraciya/paths/~1test-integration~1cert-request~1status/post).
    ///
    /// Repeated after a temporary failure: although a `POST`, it only reads.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 404 (no application with this CSR),
    ///   500.
    /// - [`Error::Decode`](crate::Error::Decode): also `approved` without a certificate.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/test-integration/cert-request/status")]
    pub fn certificate_status(&self, csr: &Csr) -> CertificateStatus {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(rename = "csrPem")]
            csr: &'a str,
        }
        let request = ApiRequest::post(CERT_REQUEST_STATUS)
            .json(&Body { csr: csr.as_str() })?
            .retry(RetryClass::Safe);
        Call::json(request).map(|Answered(status)| status)
    }
}

/// Changes the defaults of a [`CertificateDesk`]; made by [`CertificateDesk::builder`].
#[cfg(feature = "tokio")]
#[derive(Debug, Clone)]
#[must_use]
pub struct CertificateDeskBuilder {
    transport: TransportBuilder,
}

#[cfg(feature = "tokio")]
impl CertificateDeskBuilder {
    monobank_core::transport_builder_methods!(only_roots transport);

    /// Makes the client.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the base URL is not
    ///   an absolute `http` or `https` URL, or has a user name, password, query or
    ///   fragment.
    /// - [`Error::InsecureUrl`](crate::Error::InsecureUrl) if the base URL is plain
    ///   `http` to a host other than this machine, without
    ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest) if the application name
    ///   given to [`user_agent`](Self::user_agent) is empty or has anything but visible
    ///   ASCII and spaces.
    pub fn build(self) -> Result<CertificateDesk> {
        Ok(CertificateDesk {
            transport: self.transport.build()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use monobank_core::Error;

    use super::*;

    #[test]
    fn certificate_is_read_as_pem_or_base64_pem() {
        let pem = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n";
        let status = |certificate: Option<&str>| CertificateStatus {
            status: ApplicationStatus::Approved,
            certificate: certificate.map(str::to_owned),
            reject_reason: None,
        };
        assert_eq!(
            status(Some(pem)).certificate_pem().as_deref(),
            Some(pem.trim())
        );
        let encoded = STANDARD.encode(pem);
        assert_eq!(
            status(Some(&encoded)).certificate_pem().as_deref(),
            Some(pem)
        );
        assert_eq!(status(Some("LS0tLS1CRUd...")).certificate_pem(), None);
        assert_eq!(
            status(Some(&STANDARD.encode("hello"))).certificate_pem(),
            None
        );
        assert_eq!(status(None).certificate_pem(), None);
    }

    /// A block of `label` with `body` between its lines.
    fn block(label: &str, body: &str) -> String {
        format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
    }

    fn request_block() -> String {
        block("CERTIFICATE REQUEST", "MIIB")
    }

    #[test]
    fn a_signing_request_goes_out_exactly_as_given() {
        for label in ["CERTIFICATE REQUEST", "NEW CERTIFICATE REQUEST"] {
            for pem in [
                block(label, "MIIB"),
                format!("\n  {}\n\n", block(label, "MIIB\nMIIB")),
                block(label, "MIIB").replace('\n', "\r\n"),
            ] {
                let encoded = STANDARD.encode(&pem);
                let from_pem = Csr::from_pem(&pem).unwrap();
                assert_eq!(from_pem.as_str(), encoded, "{pem}");
                let from_base64 = Csr::from_base64(encoded.clone()).unwrap();
                assert_eq!(from_base64.as_str(), encoded, "{pem}");
                // Base64 wrapped into lines, as the `base64` tool writes it.
                let wrapped = format!("{}\n{}\n", &encoded[..20], &encoded[20..]);
                let from_base64 = Csr::from_base64(wrapped.clone()).unwrap();
                assert_eq!(from_base64.as_str(), wrapped, "{pem}");
            }
        }
        let csr = Csr::from_pem(&request_block()).unwrap();
        assert_eq!(
            format!("{csr:?}"),
            format!("Csr(<{} characters>)", csr.as_str().len())
        );
    }

    #[test]
    fn only_a_certificate_signing_request_is_accepted() {
        let request = request_block();
        let key = block("PRIVATE KEY", "SECRETKEY");
        let certificate = block("CERTIFICATE", "MIIC");
        for text in [
            String::new(),
            "not PEM".to_owned(),
            key.clone(),
            certificate,
            format!("{request}{key}"),
            format!("{key}{request}"),
            format!("{request}{request}"),
            format!("Subject: x\n{request}"),
            format!("{request}trailing"),
            // Broken blocks.
            "-----BEGIN CERTIFICATE REQUEST-----".to_owned(),
            "-----BEGIN CERTIFICATE REQUEST-----\nMIIB\n".to_owned(),
            "-----BEGIN CERTIFICATE REQUEST-----\nMIIB\n-----END CERTIFICATE-----\n".to_owned(),
            request.replace("REQUEST-----\nMIIB", "REQUEST-----MIIB"),
            block("CERTIFICATE REQUEST", ""),
            block("CERTIFICATE REQUEST", "not base64!"),
            block(
                "CERTIFICATE REQUEST",
                "MIIB\n-----BEGIN PRIVATE KEY-----\nAAAA",
            ),
        ] {
            for result in [
                Csr::from_pem(&text),
                Csr::from_base64(STANDARD.encode(&text)),
            ] {
                let Err(Error::InvalidRequest(error)) = result else {
                    panic!("accepted: {text}");
                };
                let expected = NOT_A_REQUEST;
                assert_eq!(error.to_string(), InvalidRequest::new(expected).to_string());
            }
        }
        // Text that is not base64 at all.
        for text in ["abc", "***", ""] {
            assert!(Csr::from_base64(text).is_err(), "{text}");
        }
    }

    #[test]
    fn debug_masks_the_contact() {
        let request = CertificateRequest::new(&Csr::from_pem(&request_block()).unwrap())
            .organization("ТОВ \"Фінтех Сервіс\"")
            .contact_person("Іваненко Іван Іванович")
            .phone("+380501234567")
            .email("ivan@example.com")
            .description("Опис")
            .edrpou("12345678");
        let debug = format!("{request:?}");
        for hidden in ["Іваненко", "380501234567", "ivan@example.com"] {
            assert!(!debug.contains(hidden), "{debug}");
        }
        assert!(request.check().is_ok());
        let long = CertificateRequest::new(&Csr::from_pem(&request_block()).unwrap())
            .organization("o")
            .contact_person("c")
            .phone("p")
            .email("e")
            .description("d")
            .edrpou("12345678901");
        assert!(long.check().is_err());
    }

    /// The spec requires all six: one that was not set is named, and nothing is sent.
    #[test]
    fn a_text_that_was_not_set_is_named() {
        let csr = Csr::from_pem(&request_block()).unwrap();
        type Set = fn(CertificateRequest) -> CertificateRequest;
        let setters: [(&str, Set); 6] = [
            ("the organization is empty", |r| r.organization("o")),
            ("the contact person is empty", |r| r.contact_person("c")),
            ("the phone is empty", |r| r.phone("p")),
            ("the e-mail is empty", |r| r.email("e")),
            ("the description is empty", |r| r.description("d")),
            ("the EDRPOU code is empty", |r| r.edrpou("1")),
        ];
        for (left_out, (words, _)) in setters.iter().enumerate() {
            let request = setters
                .iter()
                .enumerate()
                .filter(|(at, _)| *at != left_out)
                .fold(CertificateRequest::new(&csr), |r, (_, (_, set))| set(r));
            let error = request.check().unwrap_err();
            assert!(error.to_string().contains(words), "{words}: {error}");
        }
    }
}

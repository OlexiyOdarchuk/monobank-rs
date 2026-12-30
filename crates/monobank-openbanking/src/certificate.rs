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
use monobank_core::{ApiRequest, Call, Result, RetryClass, StatusCode};
#[cfg(feature = "tokio")]
use monobank_core::{Transport, TransportBuilder};
use serde::{Deserialize, Serialize};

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
    #[must_use]
    pub fn from_pem(pem: &str) -> Self {
        Self(STANDARD.encode(pem.as_bytes()))
    }

    /// The CSR as the desk takes it: PEM text already base64-encoded (`LS0tLS1CRUdJTi...`).
    #[must_use]
    pub fn from_base64(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text sent as `csrPem`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// An application for a test certificate: what
/// [`CertificateDesk::request_certificate`](LinkDesk::request_certificate) sends.
///
/// A person reads it. `Debug` masks the contact person, phone and e-mail.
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
    /// An application of `organization` (`organization`, at most 500 characters),
    /// with `contact_person` (`contactPerson`, 200), their `phone` (`phone`, 50) and
    /// `email` (`email`, 200), what you will do with the API (`description`, 2000), the
    /// organisation's ЄДРПОУ code (`edrpou`, 10) and the `csr` (`csrPem`).
    pub fn new(
        organization: impl Into<String>,
        contact_person: impl Into<String>,
        phone: impl Into<String>,
        email: impl Into<String>,
        description: impl Into<String>,
        edrpou: impl Into<String>,
        csr: &Csr,
    ) -> Self {
        Self {
            organization: organization.into(),
            contact_person: contact_person.into(),
            phone: phone.into(),
            email: email.into(),
            description: description.into(),
            edrpou: edrpou.into(),
            csr: csr.0.clone(),
        }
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
        require(&self.csr, "the CSR is empty")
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
/// let csr = Csr::from_pem(&std::fs::read_to_string("qwac.csr")?);
/// let desk = CertificateDesk::new();
/// desk.request_certificate(&CertificateRequest::new(
///     "ТОВ \"Фінтех Сервіс\"",
///     "Іваненко Іван Іванович",
///     "+380501234567",
///     "test@example.com",
///     "Агрегація рахунків для бухгалтерії",
///     "12345678",
///     &csr,
/// ))
/// .await?;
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
    ///   [`ApiError::is_rate_limited`](crate::ApiError::is_rate_limited)), 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest), nothing sent: an
    ///   empty field, or one longer than the spec allows.
    /// - [`Error::Transport`](crate::Error::Transport): no answer; check with
    ///   [`certificate_status`](LinkDesk::certificate_status) before applying again.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/test-integration/cert-request")]
    pub fn request_certificate(&self, request: &CertificateRequest) -> Option<ApplicationStatus> {
        request.check()?;
        let call = ApiRequest::post(CERT_REQUEST)
            .json(request)?
            .expect(&[StatusCode::CREATED]);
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
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `csr` is empty;
    ///   nothing sent.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/test-integration/cert-request/status")]
    pub fn certificate_status(&self, csr: &Csr) -> CertificateStatus {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(rename = "csrPem")]
            csr: &'a str,
        }
        require(csr.as_str(), "the CSR is empty")?;
        ApiRequest::post(CERT_REQUEST_STATUS)
            .json(&Body { csr: csr.as_str() })?
            .retry(RetryClass::Safe)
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
    monobank_core::transport_builder_methods!(transport);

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

    #[test]
    fn csr_is_base64_of_the_pem() {
        let csr = Csr::from_pem("-----BEGIN CERTIFICATE REQUEST-----");
        assert!(csr.as_str().starts_with("LS0tLS1CRUdJTi"));
        assert_eq!(Csr::from_base64("abc").as_str(), "abc");
        assert_eq!(
            format!("{:?}", Csr::from_base64("abc")),
            "Csr(<3 characters>)"
        );
    }

    #[test]
    fn debug_masks_the_contact() {
        let request = CertificateRequest::new(
            "ТОВ \"Фінтех Сервіс\"",
            "Іваненко Іван Іванович",
            "+380501234567",
            "ivan@example.com",
            "Опис",
            "12345678",
            &Csr::from_base64("abc"),
        );
        let debug = format!("{request:?}");
        for hidden in ["Іваненко", "380501234567", "ivan@example.com"] {
            assert!(!debug.contains(hidden), "{debug}");
        }
        assert!(request.check().is_ok());
        let long = CertificateRequest::new(
            "o",
            "c",
            "p",
            "e",
            "d",
            "12345678901",
            &Csr::from_base64("x"),
        );
        assert!(long.check().is_err());
    }
}

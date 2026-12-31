//! The company: its registration, settings, name and details.

use core::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use monobank_core::Result;
use serde::{Deserialize, Deserializer, Serialize};

use crate::access::RequestId;
use crate::check::{self, invalid};
use crate::key::KeyId;
use crate::permission::Permissions;
use crate::prelude::*;
use crate::redact::{Initial, Len, Redacted, UrlOrigin, redact_opt};
use crate::wire::{filled, not_blank, readable, readable_or_default};

/// The most a registration logo may have: 200 KB (the spec).
pub const MAX_REGISTRATION_LOGO_BYTES: usize = 200 * 1024;

/// The most a logo sent with [`CompanyUpdate::logo`] may have: 100 KB (the spec).
pub const MAX_UPDATE_LOGO_BYTES: usize = 100 * 1024;

/// An application to use the API (`RegistrationKeyRequest`), for
/// [`Client::register`](crate::LinkClient::register). The key's public half is added by
/// the client.
///
/// Applying in the cabinet at <https://api.monobank.ua/> is easier (the spec); this is
/// the alternative through the API. The spec requires every field, so call every setter:
/// one that was not set is refused before sending, and named. Checked too, with the spec's
/// limits:
///
/// - `name`: 1 to 200 characters, unique among companies;
/// - `description` (what the API is for): at most 94 characters;
/// - `contact_person`: 1 to 100 characters;
/// - `phone`: 10 or 12 digits, no `+` or spaces (`380671234567`); the application is
///   tied to the monobank client with this number;
/// - `email`: an address, unique among applications under review;
/// - `logo`: the image's bytes, PNG or JPEG, at most
///   [`MAX_REGISTRATION_LOGO_BYTES`]; it must also be square within 5 px, which only
///   the bank checks. The SDK sends it as base64.
///
/// ```
/// use monobank_corporate::Registration;
///
/// # let logo = vec![0x89, b'P', b'N', b'G'];
/// let registration = Registration::new(logo)
///     .name("ТОВ \"Ворона\"")
///     .description("Сервіс обліку персональних фінансів")
///     .contact_person("Роман Шевченко")
///     .phone("380671234567")
///     .email("etc@example.com");
/// # let _ = registration;
/// ```
///
/// `Debug` shows the first letters of the company's and the contact person's names and the
/// logo's size, and hides the description, the phone and the e-mail.
#[derive(Clone)]
#[must_use]
#[doc(alias = "RegistrationKeyRequest")]
pub struct Registration {
    name: String,
    /// `None` until it is set: an empty one is allowed.
    description: Option<String>,
    contact_person: String,
    phone: String,
    email: String,
    logo: Vec<u8>,
}

impl Registration {
    /// An application with the `logo` (`logo`). The five texts are set by name, as nothing
    /// else would tell a company's name from a person's: call every setter.
    pub fn new(logo: impl Into<Vec<u8>>) -> Self {
        Self {
            name: String::new(),
            description: None,
            contact_person: String::new(),
            phone: String::new(),
            email: String::new(),
            logo: logo.into(),
        }
    }

    /// The company's name (`name`).
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// What the API is for (`description`).
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// The contact person (`contactPerson`).
    pub fn contact_person(mut self, contact_person: impl Into<String>) -> Self {
        self.contact_person = contact_person.into();
        self
    }

    /// The contact person's phone (`phone`).
    pub fn phone(mut self, phone: impl Into<String>) -> Self {
        self.phone = phone.into();
        self
    }

    /// The contact person's e-mail (`email`).
    pub fn email(mut self, email: impl Into<String>) -> Self {
        self.email = email.into();
        self
    }

    pub(crate) fn check(&self) -> Result<()> {
        check::text(&self.name, "the company name", 200, true)?;
        let Some(description) = &self.description else {
            return Err(invalid("the description is not set"));
        };
        check::text(description, "the description", 94, false)?;
        check::text(&self.contact_person, "the contact person", 100, true)?;
        check::phone(&self.phone)?;
        check::email(&self.email)?;
        check::logo(&self.logo, MAX_REGISTRATION_LOGO_BYTES)
    }

    pub(crate) fn body(&self, pubkey: String) -> RegistrationBody<'_> {
        RegistrationBody {
            pubkey,
            name: &self.name,
            description: self.description.as_deref().unwrap_or_default(),
            contact_person: &self.contact_person,
            phone: &self.phone,
            email: &self.email,
            logo: STANDARD.encode(&self.logo),
        }
    }
}

impl fmt::Debug for Registration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registration")
            .field("name", &Initial(&self.name))
            .field("description", &Redacted)
            .field("contact_person", &Initial(&self.contact_person))
            .field("phone", &Redacted)
            .field("email", &Redacted)
            .field("logo", &Len(self.logo.len()))
            .finish()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RegistrationBody<'a> {
    pubkey: String,
    name: &'a str,
    description: &'a str,
    contact_person: &'a str,
    phone: &'a str,
    email: &'a str,
    logo: String,
}

/// `{"pubkey": ...}`: the body of the registration status and cancel calls.
#[derive(Serialize)]
pub(crate) struct PubkeyBody {
    pub(crate) pubkey: String,
}

monobank_core::string_enum! {
    /// The state of the company's application (`status`).
    #[doc(alias = "RegistrationStatusResponse.status")]
    pub enum RegistrationStatus {
        /// Created through the API: finish it in the cabinet at
        /// <https://api.monobank.ua/> as the monobank client with the application's
        /// phone, and sign the agreement in the app.
        Draft = "Draft",
        /// Filed by a person who is neither a sole proprietor nor a director: a sole
        /// proprietor or director signs the agreement by scanning the cabinet's QR code.
        WaitSigner = "WaitSigner",
        /// The applicant is a company director and must choose in the cabinet on whose
        /// behalf to sign (sole proprietor or company).
        WaitSignAs = "WaitSignAs",
        /// The agreement waits for the owner's signature in the app.
        WaitSign = "WaitSign",
        /// Signed; the bank reviews it by hand (usually up to 3 working days).
        New = "New",
        /// Approved: the key id is the `X-Key-Id` of every call.
        Approved = "Approved",
        /// Declined by the bank.
        Declined = "Declined",
        /// The signing of the agreement was declined.
        SignRejected = "SignRejected",
        /// The time to sign the agreement ran out.
        SignExpired = "SignExpired",
        /// Cancelled by the applicant.
        Canceled = "Canceled",
        /// Not saved (an application with this key exists already); only in the answer
        /// of [`Client::register`](crate::LinkClient::register), which returns it as an
        /// error.
        Failed = "FAILED",
    }
}

impl RegistrationStatus {
    /// Whether the application will not change any more: approved, declined, signing
    /// declined or expired, cancelled. Stop polling then.
    #[must_use]
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Approved
                | Self::Declined
                | Self::SignRejected
                | Self::SignExpired
                | Self::Canceled
                | Self::Failed
        )
    }
}

/// `{"status": ...}` of the registration and its cancellation.
#[derive(Deserialize)]
pub(crate) struct StatusOnly {
    #[serde(deserialize_with = "not_blank")]
    pub(crate) status: RegistrationStatus,
}

/// Where the company's application stands (`RegistrationStatusResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "RegistrationStatusResponse")]
pub struct RegistrationState {
    /// The state.
    pub status: RegistrationStatus,
    /// The key's id once approved (`keyId`): the same as
    /// [`CorporateKey::key_id`](crate::CorporateKey::key_id). `None` while it is empty.
    #[serde(
        default,
        deserialize_with = "empty_key_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub key_id: Option<KeyId>,
}

fn empty_key_id<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> core::result::Result<Option<KeyId>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|id| !id.is_empty())
        .map(KeyId::new))
}

/// The company as the bank keeps it (`SettingsResponse`), from
/// [`Client::settings`](crate::LinkClient::settings).
///
/// Only the id, the name and the public key are certain to be there:
/// another field that the answer leaves out, or that cannot be read, is `None` (an empty
/// text for the logo).
///
/// `Debug` hides the name, description, phone, e-mail and the webhook's path, and shows
/// the first letter of the contact person's name and the logo's size.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "SettingsResponse")]
pub struct Settings {
    /// The id of the company's key (`id`, "ID ключа сервісу"): the `X-Key-Id` of every
    /// call, and the `keyId` that `registration/status` returns once the application is
    /// approved.
    pub id: KeyId,
    /// The company's name (`name`).
    pub name: String,
    /// The permissions the bank lets the company ask clients for (`permission`); `None` if
    /// the answer does not say, which is not an empty set.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub permission: Option<Permissions>,
    /// The public key, hex of the uncompressed point (`pubkey`, 65 bytes).
    pub pubkey: String,
    /// The logo, base64 (`logo`).
    #[serde(default, deserialize_with = "readable_or_default")]
    pub logo: String,
    /// Where the bank sends the events of all clients (`webhook`); `None` if not set.
    /// The only way to read it.
    #[serde(
        default,
        deserialize_with = "filled",
        skip_serializing_if = "Option::is_none"
    )]
    pub webhook: Option<String>,
    /// The application's state (`status`; `Approved` for a working key); `None` when
    /// the key is not tied to an application.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<RegistrationStatus>,
    /// What the API is for (`description`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    /// The contact person (`contactPerson`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub contact_person: Option<String>,
    /// The contact phone (`phone`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub phone: Option<String>,
    /// The contact e-mail (`email`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub email: Option<String>,
    /// Whether a rename can be asked for now (`canRename`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub can_rename: Option<bool>,
    /// Permissions asked of the bank's operator, not decided yet
    /// (`permissionsPending`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub permissions_pending: Option<Permissions>,
    /// Permissions the company can get without a review (`permissionsWhitelist`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub permissions_whitelist: Option<Permissions>,
    /// The last request to change the permissions (`permissionRequest`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub permission_request: Option<PermissionRequest>,
    /// The last request to change the name (`renameRequest`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub rename_request: Option<RenameRequest>,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("id", &self.id)
            .field("name", &Redacted)
            .field("permission", &self.permission)
            .field("pubkey", &self.pubkey)
            .field("logo", &Len(self.logo.len()))
            .field("webhook", &self.webhook.as_deref().map(UrlOrigin))
            .field("status", &self.status)
            .field("description", &redact_opt(self.description.as_ref()))
            .field(
                "contact_person",
                &self.contact_person.as_deref().map(Initial),
            )
            .field("phone", &self.phone.as_ref().map(|_| Redacted))
            .field("email", &self.email.as_ref().map(|_| Redacted))
            .field("can_rename", &self.can_rename)
            .field("permissions_pending", &self.permissions_pending)
            .field("permissions_whitelist", &self.permissions_whitelist)
            .field("permission_request", &self.permission_request)
            .field("rename_request", &self.rename_request)
            .finish()
    }
}

/// The company after a change (`ProviderInfo`): the answer of
/// [`Client::update`](crate::LinkClient::update), [`Client::rename`](crate::LinkClient::rename)
/// and [`Client::cancel_rename`](crate::LinkClient::cancel_rename), which say what each needs.
/// The spec requires no field: one that the answer leaves out, or that cannot be read, is
/// `None`.
///
/// `Debug` hides the description, contact person, phone and e-mail.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "ProviderInfo")]
pub struct CompanyInfo {
    /// The application's state (`status`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<RegistrationStatus>,
    /// What the API is for (`description`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    /// The contact person (`contactPerson`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub contact_person: Option<String>,
    /// The contact phone (`phone`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub phone: Option<String>,
    /// The contact e-mail (`email`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub email: Option<String>,
    /// Whether a rename can be asked for now (`canRename`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub can_rename: Option<bool>,
    /// Permissions waiting for the operator (`permissionsPending`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub permissions_pending: Option<Permissions>,
    /// Permissions available without a review (`permissionsWhitelist`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub permissions_whitelist: Option<Permissions>,
    /// The last request to change the permissions (`permissionRequest`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub permission_request: Option<PermissionRequest>,
    /// The last request to change the name (`renameRequest`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub rename_request: Option<RenameRequest>,
}

impl fmt::Debug for CompanyInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompanyInfo")
            .field("status", &self.status)
            .field("description", &redact_opt(self.description.as_ref()))
            .field(
                "contact_person",
                &self.contact_person.as_deref().map(Initial),
            )
            .field("phone", &self.phone.as_ref().map(|_| Redacted))
            .field("email", &self.email.as_ref().map(|_| Redacted))
            .field("can_rename", &self.can_rename)
            .field("permissions_pending", &self.permissions_pending)
            .field("permissions_whitelist", &self.permissions_whitelist)
            .field("permission_request", &self.permission_request)
            .field("rename_request", &self.rename_request)
            .finish()
    }
}

monobank_core::string_enum! {
    /// The state of a request to change the permissions (`permissionRequest.status`).
    pub enum PermissionRequestStatus {
        /// The operator reviews it.
        Review = "review",
        /// Everything asked for was given.
        Approved = "approved",
        /// Some of it was given.
        Partial = "partial",
        /// Declined.
        Declined = "declined",
    }
}

/// A request to change the company's permissions (`PermRequestView`).
///
/// The spec gives the times as strings without a format, so they are kept as sent.
/// `Debug` hides the operator's comment.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "PermRequestView")]
pub struct PermissionRequest {
    /// The request's id (`id`); empty if the answer has none.
    #[serde(default, deserialize_with = "readable_or_default")]
    pub id: String,
    /// Its state (`status`); the spec does not promise it.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<PermissionRequestStatus>,
    /// What was asked for (`requested`); `None` if the answer does not say.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub requested: Option<Permissions>,
    /// What was given (`granted`); `None` if the answer does not say, which is not the same
    /// as nothing.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub granted: Option<Permissions>,
    /// The operator's comment (`cause`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub cause: Option<String>,
    /// When it was made (`created`), as sent.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub created: Option<String>,
    /// When it was decided (`resolvedAt`), as sent.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub resolved_at: Option<String>,
}

impl fmt::Debug for PermissionRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PermissionRequest")
            .field("id", &self.id)
            .field("status", &self.status)
            .field("requested", &self.requested)
            .field("granted", &self.granted)
            .field("cause", &redact_opt(self.cause.as_ref()))
            .field("created", &self.created)
            .field("resolved_at", &self.resolved_at)
            .finish()
    }
}

monobank_core::string_enum! {
    /// The state of a request to change the name (`renameRequest.status`).
    pub enum RenameStatus {
        /// Waits for the owner's signature in the app.
        WaitSign = "waitSign",
        /// The operator reviews it.
        Review = "review",
        /// The owner declined to sign.
        SignRejected = "signRejected",
        /// Approved: the new name is in force.
        Approved = "approved",
        /// Declined by the operator.
        Declined = "declined",
        /// Cancelled.
        Canceled = "canceled",
        /// Not signed in time.
        Expired = "expired",
        /// Failed; [`RenameRequest::cause`] has a code (`noFopCard`, `notDirector`,
        /// `internal`).
        Failed = "failed",
    }
}

/// A request to change the company's name (`RenameRequestView`).
///
/// The spec gives the times as strings without a format, so they are kept as sent.
/// `Debug` hides both names (a sole trader's is a person's) and the operator's comment.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "RenameRequestView")]
pub struct RenameRequest {
    /// The request's id (`id`); empty if the answer has none.
    #[serde(default, deserialize_with = "readable_or_default")]
    pub id: String,
    /// Its state (`status`); the spec does not promise it, but the answers of
    /// [`Client::rename`](crate::LinkClient::rename) and
    /// [`Client::cancel_rename`](crate::LinkClient::cancel_rename) always have it.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub status: Option<RenameStatus>,
    /// The new name (`name`); empty if the answer has none.
    #[serde(default, deserialize_with = "readable_or_default")]
    pub name: String,
    /// The name before (`oldName`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub old_name: Option<String>,
    /// The operator's comment, or a code for `failed` (`cause`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub cause: Option<String>,
    /// When it was made (`created`), as sent.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub created: Option<String>,
    /// When it last changed (`modified`), as sent.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub modified: Option<String>,
    /// When it was decided (`resolvedAt`), as sent.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub resolved_at: Option<String>,
}

impl fmt::Debug for RenameRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenameRequest")
            .field("id", &self.id)
            .field("status", &self.status)
            .field("name", &Redacted)
            .field("old_name", &redact_opt(self.old_name.as_ref()))
            .field("cause", &redact_opt(self.cause.as_ref()))
            .field("created", &self.created)
            .field("modified", &self.modified)
            .field("resolved_at", &self.resolved_at)
            .finish()
    }
}

/// Changes to the company's details (`UpdateCompanyRequest`), for
/// [`Client::update`](crate::LinkClient::update). Only what is set is sent.
///
/// ```
/// use monobank_corporate::{CompanyUpdate, Permissions};
///
/// let update = CompanyUpdate::new()
///     .email("support@example.com")
///     .permissions(Permissions::from_letters("psf"));
/// # let _ = update;
/// ```
///
/// What is checked before sending, as [`Client::update`](crate::LinkClient::update) does:
///
/// - the logo is a PNG or JPEG of at most [`MAX_UPDATE_LOGO_BYTES`] (the spec);
/// - at least one field is set. This is the SDK's own decision: the spec makes every
///   field optional and states no rule against `{}`;
/// - a permission set that is given is not empty. This is the SDK's own guard: the
///   spec takes the set as the whole wanted one, so an empty one would remove every
///   right.
///
/// The phone and the e-mail are sent as given, an empty one included: the corporate
/// spec `v261113` states a phone format for registration only, and none for the
/// e-mail here, so the bank decides.
///
/// `Debug` hides the phone and the e-mail and shows the logo's size.
#[derive(Clone, Default)]
#[must_use]
#[doc(alias = "UpdateCompanyRequest")]
pub struct CompanyUpdate {
    email: Option<String>,
    phone: Option<String>,
    logo: Option<Vec<u8>>,
    remove_logo: bool,
    permissions: Option<Permissions>,
}

impl fmt::Debug for CompanyUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompanyUpdate")
            .field("email", &self.email.as_ref().map(|_| Redacted))
            .field("phone", &self.phone.as_ref().map(|_| Redacted))
            .field("logo", &self.logo.as_ref().map(|logo| Len(logo.len())))
            .field("remove_logo", &self.remove_logo)
            .field("permissions", &self.permissions)
            .finish()
    }
}

impl CompanyUpdate {
    /// No changes yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// A new contact e-mail (`email`); not one another application uses.
    pub fn email(mut self, email: impl Into<String>) -> Self {
        self.email = Some(email.into());
        self
    }

    /// A new contact phone (`phone`), sent as given.
    pub fn phone(mut self, phone: impl Into<String>) -> Self {
        self.phone = Some(phone.into());
        self
    }

    /// A new logo (`logo`): the image's bytes, PNG or JPEG, at most
    /// [`MAX_UPDATE_LOGO_BYTES`], square within 5 px.
    pub fn logo(mut self, logo: impl Into<Vec<u8>>) -> Self {
        self.logo = Some(logo.into());
        self
    }

    /// Resets the logo to the default one (`removeLogo`); the bank ignores it when a
    /// [`logo`](Self::logo) is sent too.
    pub fn remove_logo(mut self) -> Self {
        self.remove_logo = true;
        self
    }

    /// The whole set of permissions the company wants (`permissions`): removed ones
    /// stop at once, added ones the bank allows are given at once, the rest wait for
    /// the operator ([`Settings::permissions_pending`]).
    pub fn permissions(mut self, permissions: impl Into<Permissions>) -> Self {
        self.permissions = Some(permissions.into());
        self
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.email.is_none()
            && self.phone.is_none()
            && self.logo.is_none()
            && !self.remove_logo
            && self.permissions.is_none()
        {
            return Err(invalid("the company update changes nothing"));
        }
        if let Some(logo) = &self.logo {
            check::logo(logo, MAX_UPDATE_LOGO_BYTES)?;
        }
        if self.permissions.as_ref().is_some_and(Permissions::is_empty) {
            return Err(invalid("the permission set of a company update is empty"));
        }
        Ok(())
    }

    pub(crate) fn body(&self) -> UpdateBody<'_> {
        UpdateBody {
            email: self.email.as_deref(),
            phone: self.phone.as_deref(),
            logo: self.logo.as_ref().map(|logo| STANDARD.encode(logo)),
            remove_logo: self.remove_logo.then_some(true),
            permissions: self.permissions.as_ref(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateBody<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    logo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remove_logo: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    permissions: Option<&'a Permissions>,
}

/// A revoked access (`GrantRevokeResponse`), from
/// [`Client::revoke_grant`](crate::LinkClient::revoke_grant).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "GrantRevokeResponse")]
pub struct GrantRevoked {
    /// The access that was revoked (`requestId`): the one asked for.
    #[serde(deserialize_with = "not_blank")]
    pub request_id: RequestId,
    /// When it ends (`expiresAt`), as sent: the spec gives no format.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub expires_at: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000";

    #[test]
    fn registration_checks_the_spec_limits() {
        let ok = |r: &Registration| r.check().is_ok();
        let base = || {
            Registration::new(PNG)
                .name("ТОВ \"Ворона\"")
                .description("Сервіс обліку персональних фінансів")
                .contact_person("Роман Шевченко")
                .phone("380671234567")
                .email("etc@example.com")
        };
        assert!(ok(&base()));
        let mut r = base();
        r.name = "я".repeat(201);
        assert!(!ok(&r));
        r = base();
        r.description = Some("я".repeat(95));
        assert!(!ok(&r));
        r = base();
        r.contact_person = String::new();
        assert!(!ok(&r));
        r = base();
        r.phone = "+380671234567".into();
        assert!(!ok(&r));
        r = base();
        r.logo = b"GIF89a".to_vec();
        assert!(!ok(&r));
        r = base();
        let mut big = PNG.to_vec();
        big.resize(MAX_REGISTRATION_LOGO_BYTES + 1, 0);
        r.logo = big;
        assert!(!ok(&r));
        let debug = format!("{:?}", base());
        for hidden in ["Шевченко", "380671234567", "etc@example.com"] {
            assert!(!debug.contains(hidden), "{debug}");
        }
    }

    #[test]
    fn update_sends_only_what_is_set() {
        assert!(CompanyUpdate::new().check().is_err());
        let update = CompanyUpdate::new()
            .phone("380671234567")
            .remove_logo()
            .permissions(Permissions::from_letters("psf"));
        update.check().unwrap();
        assert_eq!(
            serde_json::to_value(update.body()).unwrap(),
            serde_json::json!({"phone": "380671234567", "removeLogo": true, "permissions": "psf"})
        );
        let mut big = PNG.to_vec();
        big.resize(MAX_UPDATE_LOGO_BYTES + 1, 0);
        assert!(CompanyUpdate::new().logo(big).check().is_err());
        assert!(
            CompanyUpdate::new()
                .permissions(Permissions::new())
                .check()
                .is_err()
        );
    }

    /// The spec `v261113` states a phone format for registration only, and none for the
    /// e-mail of an update: the bank decides there.
    #[test]
    fn phone_and_email_formats_are_checked_at_registration_only() {
        for phone in ["+38 (067) 123-45-67", "123", ""] {
            let update = CompanyUpdate::new().phone(phone);
            assert!(update.check().is_ok(), "{phone:?}");
            assert_eq!(
                serde_json::to_value(update.body()).unwrap(),
                serde_json::json!({ "phone": phone })
            );
            let r = Registration::new(PNG)
                .name("n")
                .description("d")
                .contact_person("c")
                .phone(phone)
                .email("etc@example.com");
            assert!(r.check().is_err(), "{phone:?}");
        }
        for email in ["not an address", ""] {
            let update = CompanyUpdate::new().email(email);
            assert!(update.check().is_ok(), "{email:?}");
            assert_eq!(
                serde_json::to_value(update.body()).unwrap(),
                serde_json::json!({ "email": email })
            );
            let r = Registration::new(PNG)
                .name("n")
                .description("d")
                .contact_person("c")
                .phone("380671234567")
                .email(email);
            assert!(r.check().is_err(), "{email:?}");
        }
    }

    /// The spec requires all five texts.
    #[test]
    fn a_text_of_the_application_that_was_not_set_is_named() {
        type Set = fn(Registration) -> Registration;
        let setters: [(&str, Set); 5] = [
            ("the company name", |r| r.name("n")),
            ("the description", |r| r.description("")),
            ("the contact person", |r| r.contact_person("c")),
            ("the phone", |r| r.phone("380671234567")),
            ("e-mail", |r| r.email("etc@example.com")),
        ];
        let all = |left_out: usize| {
            setters
                .iter()
                .enumerate()
                .filter(|(at, _)| *at != left_out)
                .fold(Registration::new(PNG), |r, (_, (_, set))| set(r))
        };
        assert!(all(usize::MAX).check().is_ok());
        for (left_out, (words, _)) in setters.iter().enumerate() {
            let error = all(left_out).check().unwrap_err();
            assert!(error.to_string().contains(words), "{words}: {error}");
        }
    }

    #[test]
    fn registration_statuses() {
        let status: RegistrationStatus = serde_json::from_str(r#""FAILED""#).unwrap();
        assert_eq!(status, RegistrationStatus::Failed);
        assert!(RegistrationStatus::SignExpired.is_final());
        assert!(!RegistrationStatus::WaitSignAs.is_final());
        let state: RegistrationState =
            serde_json::from_str(r#"{"keyId":"","status":"New"}"#).unwrap();
        assert_eq!(state.key_id, None);
    }

    /// `PermRequestView` and `RenameRequestView` require no field (the spec).
    #[test]
    fn empty_request_views_decode() {
        let info: CompanyInfo =
            serde_json::from_str(r#"{"permissionRequest":{},"renameRequest":{}}"#).unwrap();
        assert_eq!(info.permission_request.unwrap().status, None);
        assert_eq!(info.rename_request.unwrap().status, None);
    }
}

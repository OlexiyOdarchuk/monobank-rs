//! Asking a client for access, and what the bank says about it.

use core::fmt;

use jiff::Timestamp;
use monobank_core::Result;
use monobank_personal::SendId;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::check::{self, invalid};
use crate::permission::{Permission, Permissions};
use crate::prelude::*;
use crate::redact::UrlOrigin;
use crate::wire::{not_blank, readable};

monobank_core::id_type! {
    #[no_debug]
    /// A client's access request (`tokenRequestId`), sent as `X-Request-Id` with every
    /// call for that client's data.
    ///
    /// Keep it with the client's record: it is how the company reads their data for
    /// 90 days. On its own it reads nothing (each request is signed with the company's
    /// key), but it names one person's grant, so `Debug` shows only its last 4
    /// characters.
    ///
    /// The client's calls refuse an id with spaces at its ends or control characters
    /// before sending ([`Error::InvalidRequest`](crate::Error::InvalidRequest)): the
    /// bank trims the header, so the signature would not match.
    #[doc(alias = "tokenRequestId")]
    #[doc(alias = "X-Request-Id")]
    pub struct RequestId;
}

impl fmt::Debug for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.as_str().chars().count();
        if count <= 8 {
            return f.write_str("RequestId(***)");
        }
        let tail: String = self.as_str().chars().skip(count - 4).collect();
        write!(f, "RequestId(***{tail})")
    }
}

/// What [`Client::request_access`](crate::LinkClient::request_access) asks the client
/// for (`POST /personal/auth/request`).
///
/// [`AccessRequest::new`] asks for every permission the company has (no
/// `X-Permissions` header, as the spec allows); [`permissions`](Self::permissions)
/// narrows it. Checked before sending, as the bank would refuse:
///
/// - the permissions are not empty, and [`Permission::Other`]`('i')` is alone (the
///   spec: `i` cannot be combined with others);
/// - [`Permission::Jars`] needs [`send_ids`](Self::send_ids), and send ids need
///   [`Permission::Jars`]; each is `jar/...` and given once;
/// - the [`callback`](Self::callback) URL is `https` (plain `http` only to this
///   machine), with a host, without user name, password or fragment. It is sent as
///   written, so spaces, line breaks, backslashes and `https:host` are refused too.
///
/// ```
/// use monobank_corporate::{AccessRequest, Permission};
///
/// let request = AccessRequest::new()
///     .permissions([Permission::Name, Permission::PersonalAccounts])
///     .callback("https://example.com/monobank/access");
/// # let _ = request;
/// ```
#[derive(Clone, Default)]
#[must_use]
#[doc(alias = "CreateRequestParams")]
pub struct AccessRequest {
    pub(crate) permissions: Option<Permissions>,
    pub(crate) callback: Option<String>,
    pub(crate) send_ids: Vec<SendId>,
    pub(crate) use_deeplink: Option<bool>,
}

impl fmt::Debug for AccessRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessRequest")
            .field("permissions", &self.permissions)
            .field("callback", &self.callback.as_deref().map(UrlOrigin))
            .field("send_ids", &self.send_ids)
            .field("use_deeplink", &self.use_deeplink)
            .finish()
    }
}

impl AccessRequest {
    /// A request for all the permissions of the company
    /// ([`Settings::permission`](crate::Settings::permission)).
    ///
    /// If those include `j` ([`Permission::Jars`]), this asks for jars too, and the
    /// spec says the bank answers 400 (`permission 'j' requires sendIds`) without
    /// [`send_ids`](Self::send_ids). Without the client's `sendId`s, name the
    /// [`permissions`](Self::permissions) you need, leaving `j` out.
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks only for these permissions (`X-Permissions`). They must be among the
    /// company's.
    #[doc(alias = "X-Permissions")]
    pub fn permissions(mut self, permissions: impl Into<Permissions>) -> Self {
        self.permissions = Some(permissions.into());
        self
    }

    /// The URL the bank calls with a `GET` carrying the `X-Request-Id` header once the
    /// client confirms (`X-Callback`). The client is not sent there.
    ///
    /// The spec says nothing of a signature on this call, so anyone who learns the URL
    /// can call it: take it as a hint and confirm with
    /// [`Client::access_status`](crate::LinkClient::access_status).
    #[doc(alias = "X-Callback")]
    pub fn callback(mut self, url: impl Into<String>) -> Self {
        self.callback = Some(url.into());
        self
    }

    /// The client's jars to ask for with [`Permission::Jars`] (`sendIds`): the part
    /// `jar/XXXXXXXXXX` of each jar's link `https://send.monobank.ua/jar/XXXXXXXXXX`,
    /// which the client gives you. All of one person.
    #[doc(alias = "sendIds")]
    pub fn send_ids(mut self, ids: impl IntoIterator<Item = SendId>) -> Self {
        self.send_ids = ids.into_iter().collect();
        self
    }

    /// `false` stops the bank from taking the client back to the company's app by its
    /// deeplink after they confirm or decline (`X-Use-Deeplink: false`). The deeplinks
    /// are set up per key by the bank, on request.
    #[doc(alias = "X-Use-Deeplink")]
    pub fn use_deeplink(mut self, use_deeplink: bool) -> Self {
        self.use_deeplink = Some(use_deeplink);
        self
    }

    /// What the bank would refuse with 400, or what makes no request at all.
    pub(crate) fn check(&self) -> Result<()> {
        if let Some(permissions) = &self.permissions {
            if permissions.is_empty() {
                return Err(invalid(
                    "the permission set is empty; AccessRequest::new() without permissions \
                     asks for all of the company's",
                ));
            }
            if permissions
                .iter()
                .any(|p| !p.letter().is_ascii_alphabetic())
            {
                return Err(invalid("a permission must be an ASCII letter"));
            }
            if permissions.contains(Permission::Other('i')) && permissions.len() > 1 {
                return Err(invalid("permission 'i' cannot be combined with others"));
            }
            let jars = permissions.contains(Permission::Jars);
            if jars && self.send_ids.is_empty() {
                return Err(invalid(
                    "permission 'j' needs the sendIds of the client's jars",
                ));
            }
            if !jars && !self.send_ids.is_empty() {
                return Err(invalid("sendIds need permission 'j'"));
            }
        }
        for (i, id) in self.send_ids.iter().enumerate() {
            let rest = id.as_str().strip_prefix("jar/").unwrap_or_default();
            if monobank_core::is_blank(rest) || rest.contains('/') {
                return Err(invalid("a sendId must look like jar/XXXXXXXXXX"));
            }
            if self.send_ids.iter().take(i).any(|other| other == id) {
                return Err(invalid("a sendId is given twice"));
            }
        }
        if let Some(callback) = &self.callback {
            check::url(callback, "the callback URL")?;
        }
        Ok(())
    }

    /// The body: `{"sendIds": [...]}`, or none.
    pub(crate) fn body(&self) -> Option<AccessBody<'_>> {
        (!self.send_ids.is_empty()).then_some(AccessBody {
            send_ids: &self.send_ids,
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AccessBody<'a> {
    send_ids: &'a [SendId],
}

/// A new access request (`TokenRequest`): show [`accept_url`](Self::accept_url) to
/// the client, keep [`request_id`](Self::request_id).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "TokenRequest")]
pub struct AccessRequestCreated {
    /// The request's id (`tokenRequestId`): `X-Request-Id` of every call for this
    /// client.
    #[serde(rename = "tokenRequestId", deserialize_with = "not_blank")]
    pub request_id: RequestId,
    /// The link the client opens on their phone, or scans as a QR code with the
    /// phone's camera (`acceptUrl`); the bank's app asks them to confirm. On iOS a
    /// third-party scanner may open it in the browser instead of the app.
    #[serde(deserialize_with = "not_blank")]
    pub accept_url: String,
}

impl fmt::Debug for AccessRequestCreated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessRequestCreated")
            .field("request_id", &self.request_id)
            .field("accept_url", &UrlOrigin(&self.accept_url))
            .finish()
    }
}

/// Where an access request stands, from
/// [`Client::access_status`](crate::LinkClient::access_status).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthStatus {
    /// The client has not confirmed yet (HTTP 401 `X-Request-Id unauthorized`). A
    /// request not confirmed within 24 hours is deleted: then the call fails with 404
    /// ([`AccessDenied::NotFound`](crate::AccessDenied::NotFound)).
    Pending,
    /// The client confirmed the access.
    ///
    /// Its [`valid_until`](Grant::valid_until) may have passed: the SDK does not compare it
    /// with a clock. Compare it with the current time before you rely on the access. The
    /// spec promises HTTP 401 after the end
    /// ([`AccessDenied::AccessPeriodExpired`](crate::AccessDenied::AccessPeriodExpired)).
    Granted(Grant),
}

impl AuthStatus {
    /// Whether the client confirmed. It does not say that the access is still in force:
    /// compare [`Grant::valid_until`] with the current time. The spec promises HTTP 401 for
    /// an access that has ended.
    #[must_use]
    pub fn is_granted(&self) -> bool {
        matches!(self, Self::Granted(_))
    }
}

/// A confirmed access (`RequestStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "RequestStatus")]
pub struct Grant {
    /// When the access ends (`validUntil`). A confirmed access lasts 90 days; a day
    /// before the end the bank offers the client to prolong it.
    ///
    /// From [`Client::access_status`](crate::LinkClient::access_status) it is `At`, or
    /// `Never` for the empty object the spec describes for an access without an end (a
    /// `null` in place of a field too). Any other answer is an error there, so it is not
    /// [`AccessEnd::Unknown`]. For a
    /// grant of that list ([`GrantInfo::expires_at`](crate::GrantInfo::expires_at)) a
    /// missing `expiresAt` is unknown instead.
    #[serde(default, skip_serializing_if = "AccessEnd::is_never")]
    pub valid_until: AccessEnd,
    /// Whether the bank has offered the client to prolong it (`prolongStatus`); `None` if it
    /// did not say so.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub prolong_status: Option<ProlongStatus>,
}

monobank_core::string_enum! {
    /// Whether the client was offered to prolong the access (`prolongStatus`).
    pub enum ProlongStatus {
        /// The offer was sent; the client has not answered yet.
        WaitDecision = "waitDecision",
    }
}

/// When an access ends: [`Grant::valid_until`] and
/// [`GrantInfo::expires_at`](crate::GrantInfo::expires_at).
///
/// In the grants list an end the SDK cannot read is [`Unknown`](Self::Unknown), not
/// [`Never`](Self::Never), so an access that ends never looks permanent, and one odd
/// value does not fail the whole answer.
/// [`Client::access_status`](crate::LinkClient::access_status) returns an error instead.
///
/// ```
/// use monobank_corporate::{AccessEnd, Grant};
///
/// # fn main() -> Result<(), serde_json::Error> {
/// let grant: Grant = serde_json::from_str(r#"{"validUntil":"2027-01-31T10:00:00Z"}"#)?;
/// match &grant.valid_until {
///     AccessEnd::Never => println!("no end"),
///     AccessEnd::At(time) => println!("until {time}"),
///     // Do not take it for a permanent access.
///     AccessEnd::Unknown(text) => println!("an end the SDK cannot read: {text}"),
///     _ => println!("an end this program does not know"),
/// }
/// # assert!(grant.valid_until.timestamp().is_some());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum AccessEnd {
    /// The access has no end: the field is `null`, or, for `validUntil` only, missing (a
    /// missing [`GrantInfo::expires_at`](crate::GrantInfo::expires_at) is
    /// [`Unknown`](Self::Unknown) with no text).
    #[default]
    Never,
    /// The access ends at this time.
    At(Timestamp),
    /// The bank sent something that is not an RFC 3339 time (a blank text too), as it
    /// came; a value that is not a text is kept as its JSON.
    Unknown(String),
}

impl AccessEnd {
    /// The time the access ends, if the SDK knows it. `None` does not mean that the
    /// access never ends: it is also the answer for [`Unknown`](Self::Unknown).
    /// Compare with [`Never`](Self::Never) to learn that.
    #[must_use]
    pub fn timestamp(&self) -> Option<Timestamp> {
        match self {
            Self::At(time) => Some(*time),
            Self::Never | Self::Unknown(_) => None,
        }
    }

    pub(crate) fn is_never(&self) -> bool {
        *self == Self::Never
    }
}

/// [`Never`](AccessEnd::Never) as null, a time as RFC 3339 in UTC, an unknown value as
/// the text it came as.
impl Serialize for AccessEnd {
    fn serialize<S: Serializer>(&self, serializer: S) -> core::result::Result<S::Ok, S::Error> {
        match self {
            Self::Never => serializer.serialize_none(),
            Self::At(time) => time.serialize(serializer),
            Self::Unknown(text) => serializer.serialize_str(text),
        }
    }
}

impl<'de> Deserialize<'de> for AccessEnd {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> core::result::Result<Self, D::Error> {
        use serde_json::Value;

        let end = match Option::<Value>::deserialize(deserializer)? {
            None | Some(Value::Null) => Self::Never,
            Some(value) => match value.as_str().and_then(|text| text.parse().ok()) {
                Some(time) => Self::At(time),
                None => {
                    // For the report of undocumented behaviour.
                    monobank_core::__private::note_unreadable(&value);
                    Self::Unknown(match value {
                        Value::String(text) => text,
                        other => other.to_string(),
                    })
                }
            },
        };
        Ok(end)
    }
}

/// The time of a grant, or `None`: a value that is there but unreadable is reported, as an
/// access end is.
pub(crate) fn grant_time<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> core::result::Result<Option<Timestamp>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| {
        let time = value.as_str().and_then(|text| text.parse().ok());
        if time.is_none() {
            monobank_core::__private::note_unreadable(&value);
        }
        time
    }))
}

/// An RFC 3339 time, or `None` for a missing, blank or unreadable one, or a value that
/// is not a text: one odd value does not fail the whole answer. One that is not blank is
/// reported by its JSON type.
pub(crate) fn lenient_time<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> core::result::Result<Option<Timestamp>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| {
        let time = value.as_str().and_then(|text| text.parse().ok());
        if time.is_none() && !value.as_str().is_some_and(monobank_core::is_blank) {
            monobank_core::__private::note_misfit(&value);
        }
        time
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jar(id: &str) -> SendId {
        SendId::new(id)
    }

    #[test]
    fn checks_what_the_bank_refuses() {
        let ok = |r: AccessRequest| r.check().is_ok();
        assert!(ok(AccessRequest::new()));
        assert!(ok(
            AccessRequest::new().permissions(Permissions::from_letters("psf"))
        ));
        assert!(ok(AccessRequest::new()
            .permissions([Permission::Jars])
            .send_ids([jar("jar/9FbwRMoYJt")])));
        assert!(!ok(AccessRequest::new().permissions(Permissions::new())));
        assert!(!ok(
            AccessRequest::new().permissions(Permissions::from_letters("is"))
        ));
        assert!(ok(
            AccessRequest::new().permissions(Permissions::from_letters("i"))
        ));
        assert!(!ok(
            AccessRequest::new().permissions(Permissions::from_letters("p\n"))
        ));
        assert!(!ok(
            AccessRequest::new().permissions(Permissions::from_letters("p1"))
        ));
        assert!(!ok(AccessRequest::new().permissions([Permission::Jars])));
        assert!(!ok(AccessRequest::new()
            .permissions([Permission::Name])
            .send_ids([jar("jar/9FbwRMoYJt")])));
        for bad in ["9FbwRMoYJt", "jar/", "jar/ ", "jar/a/b"] {
            assert!(
                !ok(AccessRequest::new()
                    .permissions([Permission::Jars])
                    .send_ids([jar(bad)])),
                "{bad}"
            );
        }
        assert!(!ok(AccessRequest::new()
            .permissions([Permission::Jars])
            .send_ids([jar("jar/a"), jar("jar/a")])));
        assert!(!ok(AccessRequest::new().callback("http://example.com/cb")));
        assert!(!ok(AccessRequest::new().callback("https:")));
        assert!(ok(AccessRequest::new().callback("https://example.com/cb")));
    }

    #[test]
    fn debug_hides_the_callback_path_and_most_of_the_id() {
        let request = AccessRequest::new().callback("https://example.com/s3cret");
        assert!(!format!("{request:?}").contains("s3cret"));
        let id = RequestId::new("uLkwh3NzFAfEkj7urj5C7AU_");
        assert_eq!(format!("{id:?}"), "RequestId(***7AU_)");
        assert_eq!(format!("{:?}", RequestId::new("short")), "RequestId(***)");
    }

    #[test]
    fn grant_reads_the_spec_example_and_an_empty_object() {
        let grant: Grant = serde_json::from_str(
            r#"{"prolongStatus":"waitDecision","validUntil":"2027-01-31T10:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(grant.prolong_status, Some(ProlongStatus::WaitDecision));
        assert_eq!(
            grant.valid_until,
            AccessEnd::At("2027-01-31T10:00:00Z".parse().unwrap())
        );
        let forever: Grant = serde_json::from_str("{}").unwrap();
        assert_eq!(forever, Grant::default());
        assert_eq!(forever.valid_until, AccessEnd::Never);
    }

    /// The spec: `validUntil` is RFC 3339 and absent for an access without an end. So
    /// only a missing or null field means "never"; text the SDK cannot read is kept, or
    /// an access that ends would look permanent.
    #[test]
    fn only_a_missing_or_null_end_is_never() {
        let end = |body: &str| {
            let grant: Grant = serde_json::from_str(body).unwrap();
            grant.valid_until
        };
        for never in ["{}", r#"{"validUntil":null}"#] {
            assert_eq!(end(never), AccessEnd::Never, "{never}");
            assert_eq!(end(never).timestamp(), None);
        }
        let time: Timestamp = "2027-01-31T10:00:00Z".parse().unwrap();
        for at in ["2027-01-31T10:00:00Z", "2027-01-31T12:00:00+02:00"] {
            let end = end(&format!(r#"{{"validUntil":"{at}"}}"#));
            assert_eq!(end, AccessEnd::At(time), "{at}");
            assert_eq!(end.timestamp(), Some(time));
        }
        for odd in ["", " ", "2027-01-31", "31.01.2027", "2027-01-31T10:00:00"] {
            let end = end(&format!(r#"{{"validUntil":"{odd}"}}"#));
            assert_eq!(end, AccessEnd::Unknown(odd.to_owned()), "{odd:?}");
            assert_eq!(end.timestamp(), None);
        }
        // Not a text: kept as its JSON.
        assert_eq!(
            end(r#"{"validUntil":1801389600}"#),
            AccessEnd::Unknown("1801389600".to_owned())
        );
    }

    #[test]
    fn an_end_is_written_as_it_came() {
        for body in [
            r#"{"validUntil":"2027-01-31T10:00:00Z"}"#,
            r#"{"validUntil":"31.01.2027"}"#,
            r#"{"validUntil":""}"#,
            "{}",
        ] {
            let grant: Grant = serde_json::from_str(body).unwrap();
            assert_eq!(serde_json::to_string(&grant).unwrap(), body);
        }
    }
}

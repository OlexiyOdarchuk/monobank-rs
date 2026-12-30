//! Active client grants, newest first.
use core::fmt;

use serde::{Deserialize, Deserializer};

use crate::access::lenient_time;
use crate::prelude::*;
use crate::{AccessEnd, Permissions, SendId, Timestamp};

monobank_core::id_type! {
    #[no_debug]
    /// Opaque continuation token for the next page of active grants.
    pub struct GrantCursor;
}

monobank_core::id_type! {
    #[no_debug]
    /// First and last four characters of an access ID. Keep the full
    /// [`RequestId`](crate::RequestId) separately for client calls.
    pub struct RequestIdMask;
}

impl fmt::Debug for GrantCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GrantCursor(***)")
    }
}

impl fmt::Debug for RequestIdMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RequestIdMask(***)")
    }
}

/// A page of the company's active grants.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "GrantsListResponse")]
pub struct GrantsPage {
    /// Client grants in descending order of issue.
    #[serde(default, deserialize_with = "null_as_empty")]
    pub grants: Vec<GrantInfo>,
    /// Where the next page starts; `None` on the last page (`nextCursor` is null,
    /// missing or blank).
    #[serde(default, deserialize_with = "blank_as_none")]
    pub next_cursor: Option<GrantCursor>,
}

/// A client's active grant to the company.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct GrantInfo {
    /// When the grant ends (`expiresAt`).
    #[serde(default)]
    pub expires_at: AccessEnd,
    /// When the client granted access (`grantedAt`, RFC 3339); `None` if the bank did
    /// not send it or the SDK could not read it.
    #[serde(default, deserialize_with = "lenient_time")]
    pub granted_at: Option<Timestamp>,
    /// Full or abbreviated name, possibly empty.
    pub name: Option<String>,
    /// Permissions granted to the provider.
    pub permissions: Option<Permissions>,
    /// Partial ID for matching against stored access IDs. Masks may collide.
    pub request_id_mask: Option<RequestIdMask>,
    /// Allowed accounts and jars with permission `j`.
    #[serde(default, deserialize_with = "null_as_empty")]
    pub send_ids: Vec<SendId>,
}

impl fmt::Debug for GrantInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrantInfo").finish_non_exhaustive()
    }
}

/// `null` read as an empty list, like a missing field.
fn null_as_empty<'de, D, T>(deserializer: D) -> core::result::Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::deserialize(deserializer)?.unwrap_or_default())
}

/// A blank cursor is the end of the list, as null is: sent back, it would be refused, and
/// a loop that drops it would start over.
fn blank_as_none<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> core::result::Result<Option<GrantCursor>, D::Error> {
    Ok(Option::<GrantCursor>::deserialize(deserializer)?
        .filter(|cursor| !cursor.as_str().trim().is_empty()))
}

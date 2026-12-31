//! Active client grants, newest first.
use alloc::collections::BTreeSet;
use core::fmt;

use monobank_core::__private::AnyJson;
use monobank_core::{Call, DecodeError, Error, Method, Result, StatusCode};
use serde::{Deserialize, Deserializer};
use sha2::{Digest as _, Sha256};

use crate::access::grant_time;
use crate::endpoints::grants_walk_call;
use crate::prelude::*;
use crate::wire::{not_blank, null_as_default, readable, readable_list};
use crate::{AccessEnd, Permissions, SendId, Timestamp, calls};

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

/// A page of the company's active grants. A row that cannot be read fails the whole
/// page, naming its number; the walk ([`GrantsPager`]) gives the other rows.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "GrantsAnswer")]
#[non_exhaustive]
#[doc(alias = "GrantsListResponse")]
pub struct GrantsPage {
    /// Client grants in descending order of issue (`grants`: an answer without it is
    /// a decode error).
    pub grants: Vec<GrantInfo>,
    /// Where the next page starts; `None` on the last page (`nextCursor` is null,
    /// missing or blank).
    pub next_cursor: Option<GrantCursor>,
}

/// A page of grants with its rows not read yet, so that one bad row does not hide the
/// others: what [`GrantsPager`]'s calls give and [`GrantsPager::take`] reads.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrantsAnswer {
    #[serde(deserialize_with = "null_as_default")]
    grants: Vec<AnyJson>,
    #[serde(default, deserialize_with = "blank_as_none")]
    next_cursor: Option<GrantCursor>,
}

impl fmt::Debug for GrantsAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The rows are personal data.
        f.debug_struct("GrantsAnswer")
            .field("rows", &self.grants.len())
            .finish_non_exhaustive()
    }
}

/// The fields of a page, for the report of undocumented behaviour: it names what
/// [`GrantsAnswer`] keeps unread.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GrantsShape {
    #[serde(default, deserialize_with = "null_as_default")]
    #[allow(dead_code, reason = "only its fields are looked at")]
    grants: Vec<GrantInfo>,
    #[serde(default, deserialize_with = "blank_as_none")]
    #[allow(dead_code, reason = "only its fields are looked at")]
    next_cursor: Option<GrantCursor>,
}

/// A row of a page that is not a grant.
pub(crate) struct BadRow {
    /// Counting from 1.
    pub(crate) number: usize,
    /// The error of a repeated field, if that is why. It names the field only.
    repeated: Option<serde_json::Error>,
}

impl BadRow {
    /// Why it is not one, without a value from it.
    pub(crate) fn why(self) -> serde_json::Error {
        self.repeated
            .unwrap_or_else(|| serde::de::Error::custom("a row is not a grant"))
    }
}

/// The rows of a page, each on its own.
fn rows(values: Vec<AnyJson>) -> impl Iterator<Item = core::result::Result<GrantInfo, BadRow>> {
    values.into_iter().enumerate().map(|(index, value)| {
        let bad = |repeated| BadRow {
            number: index + 1,
            repeated,
        };
        // A struct also reads from a list, field by field.
        if !value.is_object() {
            return Err(bad(None));
        }
        let row = value.loosely().map_err(|error| bad(Some(error)))?;
        row.ok_or_else(|| bad(None))
    })
}

impl TryFrom<GrantsAnswer> for GrantsPage {
    type Error = String;

    fn try_from(answer: GrantsAnswer) -> core::result::Result<Self, String> {
        answer.into_page().map_err(|row| match row.repeated {
            Some(error) => error.to_string(),
            None => format!("grant {} of the page cannot be read", row.number),
        })
    }
}

impl GrantsAnswer {
    /// The page, if every row is a grant; the first that is not.
    pub(crate) fn into_page(self) -> core::result::Result<GrantsPage, BadRow> {
        Ok(GrantsPage {
            grants: rows(self.grants).collect::<core::result::Result<_, _>>()?,
            next_cursor: self.next_cursor,
        })
    }
}

/// A client's active grant to the company. Only the mask, which says which access it
/// is, is needed: another field the SDK cannot read is as if not sent (an end is
/// [`AccessEnd::Unknown`]).
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct GrantInfo {
    /// When the grant ends (`expiresAt`): `null` means it does not. A grant without
    /// the field is [`AccessEnd::Unknown`] with no text, not one without an end.
    #[serde(default = "unsaid_end")]
    pub expires_at: AccessEnd,
    /// When the client granted access (`grantedAt`, RFC 3339); `None` if the bank did
    /// not send it or the SDK could not read it.
    #[serde(default, deserialize_with = "grant_time")]
    pub granted_at: Option<Timestamp>,
    /// Full or abbreviated name, possibly empty.
    #[serde(default, deserialize_with = "readable")]
    pub name: Option<String>,
    /// Permissions granted to the provider.
    #[serde(default, deserialize_with = "readable")]
    pub permissions: Option<Permissions>,
    /// Partial ID for matching against stored access IDs (`requestIdMask`). Masks may
    /// collide. A row without one is not a grant.
    #[serde(deserialize_with = "not_blank")]
    pub request_id_mask: RequestIdMask,
    /// Allowed accounts and jars with permission `j`.
    #[serde(default, deserialize_with = "readable_list")]
    pub send_ids: Vec<SendId>,
}

impl fmt::Debug for GrantInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrantInfo").finish_non_exhaustive()
    }
}

/// The end of a grant that says nothing of it (the spec: only `null` is "no end").
fn unsaid_end() -> AccessEnd {
    AccessEnd::Unknown(String::new())
}

/// A blank cursor is the end of the list, as null is: sent back, it would be refused, and
/// a loop that drops it would start over.
fn blank_as_none<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> core::result::Result<Option<GrantCursor>, D::Error> {
    Ok(Option::<GrantCursor>::deserialize(deserializer)?
        .filter(|cursor| !cursor.as_str().trim().is_empty()))
}

/// The most pages a walk reads: ten million grants at 100 a page, a week of requests at
/// the bank's limit. It bounds what the walk remembers of the cursors.
const MAX_PAGES: usize = 100_000;

/// A walk over all pages of grants without I/O: which call comes next. The clients'
/// `grants_stream` (blocking: `grants_iter`) runs it.
///
/// 1. [`next_call`](Self::next_call) gives the [`Call`] to send (sign it like any
///    other), or `None` when the last page is read.
/// 2. Its answer goes to [`take`](Self::take), which returns the page's grants.
/// 3. Go back to 1. The bank allows 10 requests a minute per key.
///
/// A row that cannot be read is an `Err` in its place; the walk goes on.
///
/// When a call fails, send it again (or stop: the grants given out so far are correct):
/// [`next_call`](Self::next_call) gives the same call until an answer to it is taken.
///
/// A `cursor` the bank has given before, in the last answer or in any earlier one, ends
/// the walk with an error instead of going round again.
///
/// ```
/// use monobank_corporate::calls::GrantsPager;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut pager = GrantsPager::new(None)?;
/// while let Some(call) = pager.next_call() {
///     let call = call?;
///     // Sign and send `call.request()`, read the answer with `call.finish(..)`.
///     # let _ = call;
///     let page = serde_json::from_str(r#"{"grants":[]}"#)?;
///     for grant in pager.take(page) {
///         println!("{:?}", grant?.expires_at);
///     }
/// }
/// # Ok(())
/// # }
/// ```
pub struct GrantsPager {
    limit: Option<u8>,
    /// The cursor of the next page to ask for; `None` for the first.
    cursor: Option<GrantCursor>,
    /// A call was given and its answer not taken yet.
    waiting: bool,
    done: bool,
    /// SHA-256 of every cursor the bank has given: 32 bytes a page, however long they
    /// are.
    seen: BTreeSet<[u8; 32]>,
    max_pages: usize,
    /// Why the walk cannot go on, told by the next `next_call`.
    failure: Option<&'static str>,
}

impl fmt::Debug for GrantsPager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrantsPager")
            .field("limit", &self.limit)
            .field("pages", &self.seen.len())
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}

impl GrantsPager {
    /// A walk from the first page, `limit` grants a page (1 to 100; `None` for the
    /// bank's 100).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`](monobank_core::Error::InvalidRequest) for a limit outside 1..=100.
    pub fn new(limit: Option<u8>) -> Result<Self> {
        drop(calls::grants(limit, None)?);
        Ok(Self {
            limit,
            cursor: None,
            waiting: false,
            done: false,
            seen: BTreeSet::new(),
            max_pages: MAX_PAGES,
            failure: None,
        })
    }

    /// The call of the next page, `None` when the walk is over. The same call until its
    /// answer is taken.
    ///
    /// # Errors
    ///
    /// Once, then `None`: [`Error::Decode`](monobank_core::Error::Decode) if the last page's `nextCursor` was given
    /// before (the bank going round), or if the walk has read 100 000 pages.
    pub fn next_call(&mut self) -> Option<Result<Call<GrantsAnswer>>> {
        if let Some(why) = self.failure.take() {
            self.done = true;
            return Some(Err(walk_error(why)));
        }
        if self.done {
            return None;
        }
        let call = grants_walk_call(self.limit, self.cursor.as_ref());
        self.waiting = call.is_ok();
        Some(call)
    }

    /// The grants of `page`, the answer to the last call, row by row: an `Err`
    /// ([`Error::Decode`](monobank_core::Error::Decode), naming the row's number) stands for a row that cannot be
    /// read. Its `nextCursor` is the next call's. Nothing when no call is waiting for
    /// its answer.
    pub fn take(&mut self, page: GrantsAnswer) -> Vec<Result<GrantInfo>> {
        if !core::mem::take(&mut self.waiting) {
            return Vec::new();
        }
        match page.next_cursor {
            None => self.done = true,
            Some(next) => {
                if !self.seen.insert(Sha256::digest(next.as_str()).into()) {
                    self.failure = Some("the bank gave a grants cursor again");
                } else if self.seen.len() >= self.max_pages {
                    self.failure = Some("too many pages of grants");
                } else {
                    self.cursor = Some(next);
                }
            }
        }
        rows(page.grants)
            .map(|row| {
                row.map_err(|row| {
                    let number = row.number;
                    decode_error(row.why()).with_item(number).into()
                })
            })
            .collect()
    }
}

/// An answer, or a row of one, that the walk cannot use.
fn walk_error(why: &'static str) -> Error {
    decode_error(serde::de::Error::custom(why))
        .with_note(why)
        .into()
}

fn decode_error(why: serde_json::Error) -> DecodeError {
    DecodeError::new(
        Method::GET,
        "/personal/corp/grants",
        StatusCode::OK,
        why,
        b"",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(next: usize) -> GrantsAnswer {
        serde_json::from_value(serde_json::json!({ "grants": [], "nextCursor": next.to_string() }))
            .unwrap()
    }

    /// Cursors that never repeat: the walk still ends, so what it remembers is bounded.
    #[test]
    fn a_walk_of_new_cursors_ends_at_the_bound() {
        let mut pager = GrantsPager::new(None).unwrap();
        assert_eq!(pager.max_pages, 100_000);
        pager.max_pages = 3;
        for next in 0..3 {
            assert!(matches!(pager.next_call(), Some(Ok(_))), "{next}");
            drop(pager.take(page(next)));
        }
        let Some(Err(error @ Error::Decode(_))) = pager.next_call() else {
            panic!("no error");
        };
        assert!(
            error.to_string().contains("too many pages of grants"),
            "{error}"
        );
        assert!(pager.next_call().is_none());
    }

    #[test]
    fn a_call_is_given_again_until_its_answer_is_taken() {
        let mut pager = GrantsPager::new(Some(1)).unwrap();
        let query = |pager: &mut GrantsPager| {
            let call = pager.next_call().unwrap().unwrap();
            call.request().path_and_query().unwrap()
        };
        assert_eq!(query(&mut pager), "/personal/corp/grants?limit=1");
        assert_eq!(query(&mut pager), "/personal/corp/grants?limit=1");
        drop(pager.take(page(7)));
        assert_eq!(query(&mut pager), "/personal/corp/grants?limit=1&cursor=7");
        drop(pager.take(page(8)));
        // A page nobody asked for changes nothing.
        drop(pager.take(page(7)));
        assert_eq!(query(&mut pager), "/personal/corp/grants?limit=1&cursor=8");
    }
}

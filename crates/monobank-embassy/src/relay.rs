//! Pull events from a relay with a dedicated client and relay key.
//! Store the cursor after each successful pull. Deduplicate events by account and
//! statement id and backfill from a statement when the gap flag is set.
//!
//! ```
//! use monobank_embassy::{Client, Connect, personal::ServerKey, relay::Cursor};
//! use monobank_embassy::core_sdk::{Result, Secret};
//!
//! async fn listen<C: Connect>(
//!     relay: &mut Client<C>, key: &Secret, bank: &ServerKey, mut cursor: Option<Cursor>,
//!     mut process: impl FnMut(Option<&[u8]>, bool) -> Result<()>,
//!     mut save: impl FnMut(&Cursor) -> Result<()>,
//! ) -> Result<()> {
//!     loop {
//!         relay.pull(key, &mut cursor, bank, &mut process).await?;
//!         if let Some(position) = &cursor {
//!             save(position)?;
//!         }
//!     }
//! }
//! ```
use super::{Client, Connect};
use alloc::string::String;
use monobank_core::SignatureError;
use monobank_core::{ApiRequest, Error, InvalidRequest, Result, Secret, StatusCode};
use monobank_personal::{ServerKey, webhook::verify};

/// A validated mailbox position. Omitted from debug output.
#[derive(Clone, PartialEq, Eq)]
pub struct Cursor {
    text: String,
    seq: u64,
}
fn invalid() -> Error {
    InvalidRequest::new("invalid relay cursor").into()
}
impl Cursor {
    /// Restore a previously saved cursor.
    ///
    /// # Errors
    /// Invalid epoch or noncanonical sequence number.
    pub fn parse(text: &str) -> Result<Self> {
        let (epoch, seq) = text.split_once('.').ok_or_else(invalid)?;
        if epoch.len() != 16
            || !epoch.bytes().all(|b| matches!(b,b'a'..=b'z'|b'2'..=b'7'))
            || !seq.bytes().all(|b| b.is_ascii_digit())
            || (seq.starts_with('0') && seq.len() > 1)
        {
            return Err(invalid());
        }
        Ok(Self {
            text: text.into(),
            seq: seq.parse().map_err(|_| invalid())?,
        })
    }
    /// The value to persist between pulls.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl<C: Connect> Client<C> {
    /// One long poll of `GET /relay/v1/events/next` (the SDK's relay).
    /// Pass the same cursor on each iteration. Fetch the bank key directly
    /// from the bank with [`server_key`](monobank_personal::calls::server_key).
    /// A key change requires refreshing it before retrying the same cursor.
    /// Processing receives the verified bytes (none on 204) and gap flag.
    /// Acknowledgement happens on the next poll after successful processing.
    ///
    /// # Errors
    /// Refuses a missing or invalid signature, invalid cursor, a client with
    /// separate credentials, and propagates transport and processing failures.
    #[doc(alias = "/relay/v1/events/next")]
    pub async fn pull(
        &mut self,
        key: &Secret,
        cursor: &mut Option<Cursor>,
        bank: &ServerKey,
        process: impl FnOnce(Option<&[u8]>, bool) -> Result<()>,
    ) -> Result<()> {
        if self.auth.is_some() || key.expose_secret().trim().is_empty() {
            return Err(InvalidRequest::new("use a dedicated client and a relay key").into());
        }
        let req = ApiRequest::get("/relay/v1/events/next")
            .query_opt("after", cursor.as_ref().map(Cursor::as_str))
            .query("wait", "25")
            .try_header("x-token", key.expose_secret())?
            .expect(&[StatusCode::OK, StatusCode::NO_CONTENT]);
        let reply = self.run(&req, None).await?;
        let next = Cursor::parse(
            reply
                .headers
                .get_str("x-mono-relay-cursor")
                .ok_or_else(invalid)?,
        )?;
        let event = reply.status == StatusCode::OK;
        let gap = match cursor {
            Some(old) if old.text.get(..16) != next.text.get(..16) => true,
            Some(old) if next.seq < old.seq || (event && next.seq == old.seq) => {
                return Err(invalid());
            }
            Some(old) => next.seq - old.seq != u64::from(event),
            None => next.seq > u64::from(event),
        };
        if event {
            if next.seq == 0 {
                return Err(invalid());
            }
            if reply
                .headers
                .get_str("x-key-id")
                .is_some_and(|id| id != bank.key_id.as_str())
            {
                return Err(SignatureError::Mismatch.into());
            }
            let signature = reply
                .headers
                .get_str("x-sign")
                .ok_or(SignatureError::Missing)?;
            verify(bank, &reply.body, signature)?;
        }
        process(event.then_some(reply.body.as_slice()), gap)?;
        *cursor = Some(next);
        Ok(())
    }
}

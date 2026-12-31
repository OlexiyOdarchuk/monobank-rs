//! Who registered which target, and what the HTTP API may change about it: the list the
//! relay matches events against.

use std::fmt;
use std::sync::Arc;

use sha2::{Digest as _, Sha256};

use super::Target;
use super::api::KeyId;
use super::filter::Filter;

/// The length of a target's id: 80 bits in base32.
const TARGET_ID_LEN: usize = 16;
const TARGET_ID_BYTES: usize = TARGET_ID_LEN * 5 / 8;
/// RFC 4648 base32 in lower case: the letters of key ids too.
const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

/// The id of a relay target: 16 characters of `[a-z2-7]`. It names the target in
/// `/relay/v1/targets/<id>` and in [`TargetStatus`](super::TargetStatus); a target is
/// never named by its URL, whose path is often a secret. A static target's id is the
/// same after a restart.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TargetId(String);

impl TargetId {
    /// Reads a target id: exactly 16 characters of `[a-z2-7]`, otherwise `None`.
    #[must_use]
    pub fn parse(id: &str) -> Option<Self> {
        valid_target_id(id).then(|| Self(id.to_owned()))
    }

    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A new random id.
    pub(crate) fn random() -> std::io::Result<Self> {
        let mut bytes = [0_u8; TARGET_ID_BYTES];
        getrandom::fill(&mut bytes)
            .map_err(|_| std::io::Error::other("the system's random number generator failed"))?;
        Ok(Self(base32(&bytes)))
    }

    /// The id of the static target with the URL `raw` that `n` static targets with the
    /// same URL come before: the first 80 bits of SHA-256 of `static|<n>|<url>`, as
    /// go-monobank-sdk makes it.
    pub(crate) fn of_static(raw: &str, n: usize) -> Self {
        let digest = Sha256::digest(format!("static|{n}|{raw}").as_bytes());
        let mut bytes = [0_u8; TARGET_ID_BYTES];
        for (out, byte) in bytes.iter_mut().zip(digest.iter()) {
            *out = *byte;
        }
        Self(base32(&bytes))
    }
}

impl fmt::Debug for TargetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TargetId({})", self.0)
    }
}

impl fmt::Display for TargetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub(crate) fn valid_target_id(id: &str) -> bool {
    id.len() == TARGET_ID_LEN && id.bytes().all(|c| BASE32.contains(&c))
}

/// 10 bytes in base32, 16 characters with no padding.
fn base32(bytes: &[u8; TARGET_ID_BYTES]) -> String {
    let bits = bytes
        .iter()
        .fold(0_u128, |bits, &byte| (bits << 8) | u128::from(byte));
    (0..TARGET_ID_LEN)
        .rev()
        .filter_map(|n| {
            let index = usize::try_from((bits >> (n * 5)) & 31).ok()?;
            BASE32.get(index).copied().map(char::from)
        })
        .collect()
}

/// Who registered a target, as the protocol's `owner` names it.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum TargetOwner {
    /// The account's own token: one slot, shared by every program using the token.
    Account,
    /// The admin secret.
    Admin,
    /// [`Relay::adopt_existing`](super::Relay::adopt_existing): the webhook the bank had
    /// before the relay.
    Adopted,
    /// A static target, from code
    /// ([`relay_to`](crate::webhook::ReceiverBuilder::relay_to)).
    Static,
    /// A relay key, by its id.
    Key(KeyId),
}

impl TargetOwner {
    /// The protocol's `owner`: `"account"`, `"admin"`, `"adopted"`, `"static"` or the
    /// key's id, as go-monobank-sdk writes it too. None of the four words has the form
    /// of a key id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Account => "account",
            Self::Admin => "admin",
            Self::Adopted => "adopted",
            Self::Static => "static",
            Self::Key(id) => id.as_str(),
        }
    }

    /// Reads an owner of the state file. A static target is never in it.
    pub(crate) fn parse_stored(text: &str) -> Option<Self> {
        match text {
            "account" => Some(Self::Account),
            "admin" => Some(Self::Admin),
            "adopted" => Some(Self::Adopted),
            _ => KeyId::parse(text).map(Self::Key),
        }
    }

    /// Whether its targets may be at private addresses, with
    /// [`allow_private_targets`](super::RelayApi::allow_private_targets).
    pub(crate) fn privileged(&self) -> bool {
        matches!(self, Self::Account | Self::Admin)
    }

    pub(crate) fn key(&self) -> Option<&KeyId> {
        match self {
            Self::Key(id) => Some(id),
            _ => None,
        }
    }
}

impl fmt::Display for TargetOwner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A target with what the API may change about it. The list of them is replaced only
/// while the change lock is held. The target is the queue: an edit keeps it, another
/// URL gets a new one.
#[derive(Clone)]
pub(crate) struct Registration {
    pub(crate) target: Arc<Target>,
    pub(crate) owner: TargetOwner,
    /// It takes one of its owner's slots: registered with `POST /personal/webhook`.
    pub(crate) slot: bool,
    /// By its owner.
    pub(crate) paused: bool,
    /// Pauses a target of the state file that the options no longer allow, until it is
    /// allowed and then unpaused or registered again. The file keeps `paused` as it was,
    /// so options that allow the target again bring it back at the next start.
    pub(crate) held_back: bool,
    /// Unix seconds.
    pub(crate) created: i64,
    /// The target's own; a key's scope applies as well.
    pub(crate) filter: Filter,
    /// Counts edits, so that undoing an adoption leaves a target edited meanwhile alone.
    pub(crate) revision: u64,
    /// Set by a change after which failures count anew: the target answered a
    /// validation `GET`, or is no longer paused. Publishing the change clears it.
    pub(crate) recovered: bool,
}

impl Registration {
    /// Whether it gets no events.
    pub(crate) fn off(&self) -> bool {
        self.paused || self.held_back
    }

    /// Registered once more with the same URL, and with `filter` when one was sent: it
    /// keeps its queue and, without a filter, its filter. A webhook adopted again gets
    /// every event again, as from the bank. `validated`: it has just answered a `GET`,
    /// so failures count anew.
    pub(crate) fn again(mut self, filter: Option<&Filter>, validated: bool) -> Self {
        self.revision += 1;
        self.recovered = validated;
        if self.owner == TargetOwner::Adopted {
            self.paused = false;
            self.filter = Filter::default();
        }
        if let Some(filter) = filter {
            self.filter = filter.clone();
        }
        self
    }
}

impl fmt::Debug for Registration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registration")
            .field("target", &self.target)
            .field("owner", &self.owner)
            .field("slot", &self.slot)
            .field("paused", &self.off())
            .field("filter", &self.filter)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_ids_are_those_of_go_monobank_sdk() {
        // Python: base64.b32encode(sha256(b"static|<n>|<url>").digest()[:10]).lower()
        let cases = [
            ("https://example.com/hook", 0, "onncmhwnyess2gyn"),
            ("https://example.com/hook", 1, "xazxjwvu7hnbjtog"),
            ("http://budget:8080/hook", 0, "5qhfwj7waielhf6h"),
        ];
        for (url, n, want) in cases {
            assert_eq!(TargetId::of_static(url, n).as_str(), want, "{url} {n}");
        }
    }

    #[test]
    fn base32_is_rfc_4648_in_lower_case() {
        let mut counting = [0_u8; 10];
        for (n, byte) in counting.iter_mut().enumerate() {
            *byte = u8::try_from(n).unwrap();
        }
        assert_eq!(base32(&counting), "aaaqeayeaudaocaj");
        assert_eq!(base32(&[0xff; 10]), "7777777777777777");
    }

    #[test]
    fn random_ids_are_target_ids() {
        for _ in 0..100 {
            let id = TargetId::random().unwrap();
            assert!(TargetId::parse(id.as_str()).is_some(), "{id}");
        }
    }

    #[test]
    fn target_ids_are_read_strictly() {
        assert!(TargetId::parse("abcdefghijklmnop").is_some());
        for bad in [
            "",
            "abcdefghijklmno",
            "abcdefghijklmnopq",
            "Abcdefghijklmnop",
            "abcdefghijklmno1",
            "abcdefghijklmno8",
        ] {
            assert!(TargetId::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn owners_are_the_protocols_words() {
        let key = KeyId::parse("abcdefghij").unwrap();
        assert_eq!(TargetOwner::Account.as_str(), "account");
        assert_eq!(TargetOwner::Admin.as_str(), "admin");
        assert_eq!(TargetOwner::Adopted.as_str(), "adopted");
        assert_eq!(TargetOwner::Static.as_str(), "static");
        assert_eq!(TargetOwner::Key(key.clone()).as_str(), "abcdefghij");
        assert_eq!(
            TargetOwner::parse_stored("abcdefghij"),
            Some(TargetOwner::Key(key))
        );
        assert_eq!(TargetOwner::parse_stored("static"), None);
        assert_eq!(TargetOwner::parse_stored("other"), None);
    }
}

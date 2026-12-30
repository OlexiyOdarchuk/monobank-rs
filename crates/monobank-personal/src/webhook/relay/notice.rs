//! What the relay says about events it dropped. A lock that deliveries and
//! `Relay::targets` need may be held where they are dropped, so the warnings are collected
//! there and written once it is free: a slow log must not hold up deliveries, and a
//! `tracing` subscriber may read the relay.
//!
//! The warnings of a change of the keys or targets are written before the next change
//! starts. So a subscriber must not start a change, or `Relay::shutdown`, and wait for it.

use super::TargetId;
use super::api::KeyId;

/// What no longer lets a queued delivery through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefusedBy {
    /// The target's own filter.
    Filter,
    /// The scope of the target's key.
    Key,
}

/// One warning: ids, hosts and numbers only, never a URL's path, a body or a key.
#[derive(Debug)]
#[must_use = "write it once the locks of deliveries are free"]
pub(crate) enum Notice {
    /// Deliveries lost with their target, which was removed or paused.
    TargetGone {
        id: TargetId,
        removed: bool,
        lost: u64,
    },
    /// Deliveries that a changed filter, or key scope, refused when they were due.
    Refused {
        id: TargetId,
        by: RefusedBy,
        lost: u64,
    },
    /// The oldest delivery pushed out of a full queue.
    QueueFull { host: String },
    /// A release with no hold: a bug in the relay.
    NotHeld { host: String },
    /// Events a mailbox dropped.
    Mailbox {
        key: KeyId,
        dropped: u64,
        why: &'static str,
    },
}

impl Notice {
    pub(crate) fn write(self) {
        match self {
            Self::TargetGone { lost: 0, .. } | Self::Mailbox { dropped: 0, .. } => {}
            Self::TargetGone {
                id,
                removed: true,
                lost,
            } => tracing::warn!(
                target_id = id.as_str(),
                lost,
                "monobank relay: a target was removed, or its key revoked or expired; its \
                 undelivered events were dropped"
            ),
            Self::TargetGone { id, lost, .. } => tracing::warn!(
                target_id = id.as_str(),
                lost,
                "monobank relay: a target was paused; its undelivered events were dropped"
            ),
            Self::Refused { id, by, lost } => tracing::warn!(
                target_id = id.as_str(),
                reason = match by {
                    RefusedBy::Filter => "the target's filter",
                    RefusedBy::Key => "the key's permissions",
                },
                lost,
                "monobank relay: queued deliveries were dropped: a changed filter or key scope \
                 no longer lets them through"
            ),
            Self::QueueFull { host } => tracing::warn!(
                host,
                "monobank relay: the queue of a target is full; its oldest delivery was dropped"
            ),
            Self::NotHeld { host } => tracing::warn!(
                host,
                "monobank relay: a target was released that was not held"
            ),
            Self::Mailbox { key, dropped, why } => tracing::warn!(
                key_id = key.as_str(),
                dropped,
                why,
                "monobank relay: a mailbox dropped events; the device sees a gap in the \
                 sequence numbers"
            ),
        }
    }
}

/// Warnings collected under a lock, written when dropped: declare it before the guard, or
/// drop it after.
#[derive(Debug, Default)]
#[must_use = "dropping it writes the warnings: do so once the locks of deliveries are free"]
pub(crate) struct Notices(Vec<Notice>);

impl Notices {
    pub(crate) fn add(&mut self, notices: impl IntoIterator<Item = Notice>) {
        self.0.extend(notices);
    }

    /// Takes over what `other` has.
    pub(crate) fn take(&mut self, other: &mut Self) {
        self.0.append(&mut other.0);
    }
}

impl Drop for Notices {
    fn drop(&mut self) {
        for notice in self.0.drain(..) {
            notice.write();
        }
    }
}

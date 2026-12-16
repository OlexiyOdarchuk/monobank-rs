//! `Debug` output without personal data.

use std::fmt;

/// Stands in for a value with personal data (a name, an avatar URL) in `Debug`, so
/// `tracing::debug!(?jar)` does not write it to a log.
pub(crate) struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

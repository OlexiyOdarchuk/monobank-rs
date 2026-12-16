//! `Debug` output without personal data or card data.

use std::fmt;

/// Stands in for a value with personal data (a name, a tax number) in `Debug`, so
/// `tracing::debug!(?row)` does not write it to a log.
pub(crate) struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// `Some(***)` or `None`: shows whether an optional value is there, not what it is.
pub(crate) fn redact_opt<T>(value: Option<&T>) -> Option<Redacted> {
    value.map(|_| Redacted)
}

/// A card number for `Debug`: the first six and the last four digits, as on a receipt
/// (PCI DSS allows no more), or `***` for a value too short to be a card number.
pub(crate) struct PanMask<'a>(pub(crate) &'a str);

impl fmt::Debug for PanMask<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pan = self.0;
        let digits = pan.len();
        // Fewer than 13 characters is no card number; showing 10 of them would show
        // almost all of it.
        match (pan.get(..6), pan.get(digits.saturating_sub(4)..)) {
            (Some(head), Some(tail)) if digits >= 13 && pan.is_ascii() => {
                write!(f, "\"{head}******{tail}\"")
            }
            _ => f.write_str("***"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pan_mask_keeps_six_and_four() {
        assert_eq!(
            format!("{:?}", PanMask("4242424242424242")),
            "\"424242******4242\""
        );
        assert_eq!(format!("{:?}", PanMask("123456789012")), "***");
        assert_eq!(format!("{:?}", PanMask("")), "***");
        assert_eq!(format!("{:?}", PanMask("4242424242424€42")), "***");
        assert_eq!(format!("{:?}", redact_opt(Some(&1))), "Some(***)");
    }
}

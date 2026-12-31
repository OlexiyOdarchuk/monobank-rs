//! An amount sent as a number, which the spec does not allow (it is a string there):
//! read as the number that was written, or refused, never rounded.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use monobank_openbanking::Amount;
use proptest::prelude::*;

/// The amount read every way an application can read it, which must all agree.
fn read(sent: &str) -> Result<String, ()> {
    #[derive(serde::Deserialize)]
    struct Flat {
        #[serde(flatten)]
        amount: Amount,
    }
    #[derive(serde::Deserialize)]
    #[serde(tag = "kind")]
    enum Tagged {
        A(Amount),
    }

    let json = format!(r#"{{"kind":"A","currency":"UAH","amount":{sent}}}"#);
    let direct = serde_json::from_str::<Amount>(&json).map(|a| a.amount);
    let flat = serde_json::from_str::<Flat>(&json).map(|a| a.amount.amount);
    let tagged = serde_json::from_str::<Tagged>(&json).map(|Tagged::A(a)| a.amount);
    let value = serde_json::from_str::<serde_json::Value>(&json)
        .and_then(serde_json::from_value::<Amount>)
        .map(|a| a.amount);
    let all = [direct, flat, tagged, value].map(|result| result.map_err(drop));
    let [first, rest @ ..] = all;
    for other in rest {
        assert_eq!(other, first, "{sent}");
    }
    first
}

#[test]
fn a_number_is_read_as_written_or_refused() {
    for (sent, text) in [
        ("100.02", "100.02"),
        ("-15.5", "-15.5"),
        ("0", "0"),
        // A number keeps no trailing zeros.
        ("100.50", "100.5"),
        ("100.00", "100"),
        ("1e2", "100"),
        ("123456789012.345", "123456789012.345"),
        // Whole numbers are exact.
        ("99999999999999", "99999999999999"),
        ("18446744073709551615", "18446744073709551615"),
        ("-9223372036854775808", "-9223372036854775808"),
    ] {
        assert_eq!(read(sent), Ok(text.to_owned()), "{sent}");
    }
    for sent in [
        // More than 15 significant digits.
        "1234567.123456789",
        "99999999999999.99",
        "-12345678901234.567",
        // Rounds to 1e14, which has one significant digit.
        "99999999999999.999",
        // Reads as 50000000000000, also one digit: only the 10^12 limit refuses it.
        "50000000000000.001",
        // A whole number past 64 bits arrives as a float.
        "18446744073709551616",
        "100000000000000000001",
        "1e300",
    ] {
        assert_eq!(read(sent), Err(()), "{sent}");
    }
    // Text is kept as written, whatever it holds.
    for text in ["100.50", "99999999999999.999", "1e2"] {
        assert_eq!(read(&format!(r#""{text}""#)), Ok(text.to_owned()));
    }
}

/// A decimal of at most 15 significant digits below 10^12, written without trailing
/// zeros: `digits` with the point `places` from the right.
fn decimal() -> impl Strategy<Value = String> {
    (any::<bool>(), 0_u64..1_000_000_000_000_000, 0_usize..=15)
        .prop_map(|(negative, digits, places)| {
            let text = format!("{digits:0>width$}", width = places + 1);
            let (whole, fraction) = text.split_at(text.len() - places);
            let fraction = fraction.trim_end_matches('0');
            let sign = if negative && digits != 0 { "-" } else { "" };
            if fraction.is_empty() {
                format!("{sign}{whole}")
            } else {
                format!("{sign}{whole}.{fraction}")
            }
        })
        .prop_filter("below 10^12", |text| {
            let whole = text.trim_start_matches('-').split('.').next().unwrap();
            whole.len() <= 12
        })
}

proptest! {
    #[test]
    fn a_number_of_up_to_15_digits_is_its_own_text(text in decimal()) {
        prop_assert_eq!(read(&text), Ok(text));
    }
}

//! The receiver formats the personal spec (`v250818`, `ClientPaymentReceiver`) states
//! for `POST /personal/payment/create`, checked before sending. Pure: no I/O. The
//! messages never quote the value: it is a card number, a phone or an account.

use crate::payment::Payee;

/// The first rule `payee` breaks, as a message for `InvalidRequest`. Values are checked
/// as given: the SDK sends them as they are, so it does not strip spaces or a `+`.
pub(crate) fn check_payee(payee: &Payee) -> Result<(), &'static str> {
    match payee {
        Payee::Iban(details) => {
            let iban = details.iban.as_str();
            let ok = iban
                .strip_prefix("UA")
                .is_some_and(|rest| rest.len() == 27 && digits(rest));
            if !ok {
                return Err("the receiver's iban must be UA and 27 digits");
            }
            if let Some(code) = &details.code
                && !((1..=20).contains(&code.len()) && digits(code))
            {
                return Err("the receiver's code must be 1 to 20 digits");
            }
            Ok(())
        }
        Payee::Card { card } => {
            let card = card.expose_secret();
            if (13..=19).contains(&card.len()) && digits(card) && luhn(card) {
                Ok(())
            } else {
                Err("the receiver's card must be 13 to 19 digits with a valid Luhn check digit")
            }
        }
        Payee::Phone { phone } => {
            let phone = phone.expose_secret();
            let local = phone.len() == 10 && phone.starts_with('0');
            let international = phone.len() == 12 && phone.starts_with("380");
            if (local || international) && digits(phone) {
                Ok(())
            } else {
                Err("the receiver's phone must be 0XXXXXXXXX or 380XXXXXXXXX")
            }
        }
    }
}

/// ASCII digits only, so `len` counts them; other scripts' digits are refused.
fn digits(value: &str) -> bool {
    value.bytes().all(|byte| byte.is_ascii_digit())
}

/// The Luhn check of a string of ASCII digits (checked before): from the right, every second digit is
/// doubled (less 9 past 9), and the sum must end in 0.
fn luhn(number: &str) -> bool {
    let sum: u32 = number
        .bytes()
        .rev()
        .enumerate()
        .map(|(position, byte)| {
            // `saturating_sub`: never a panic, even if a non-digit got here.
            let digit = u32::from(byte.saturating_sub(b'0'));
            if position % 2 == 1 {
                let doubled = digit * 2;
                if doubled > 9 { doubled - 9 } else { doubled }
            } else {
                digit
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

#[cfg(test)]
mod tests {
    use super::check_payee;
    use crate::payment::{IbanPayee, Payee};
    use crate::{Iban, Secret};

    fn iban(value: &str) -> Payee {
        Payee::Iban(IbanPayee::new(Iban::new(value)))
    }

    fn code(value: &str) -> Payee {
        Payee::Iban(IbanPayee::new(Iban::new("UA213223130000026007233566001")).code(value))
    }

    fn card(value: &str) -> Payee {
        Payee::Card {
            card: Secret::new(value),
        }
    }

    fn phone(value: &str) -> Payee {
        Payee::Phone {
            phone: Secret::new(value),
        }
    }

    // The spec: "IBAN отримувача (UA + 27 цифр)", example UA213223130000026007233566001.
    #[test]
    fn iban_is_ua_and_27_digits() {
        assert_eq!(check_payee(&iban("UA213223130000026007233566001")), Ok(()));
        for bad in [
            "",
            "UA21322313000002600723356600",   // 26 digits
            "UA2132231300000260072335660011", // 28 digits
            "ua213223130000026007233566001",
            "PL213223130000026007233566001",
            "UA21322313000002600723356600A",
            "UA 213223130000026007233566001",
            "UA21322313000002600723356600١", // a digit, but not an ASCII one
        ] {
            assert!(check_payee(&iban(bad)).is_err(), "{bad:?}");
        }
    }

    // The spec: "Код ЄДРПОУ / РНОКПП отримувача (лише цифри, до 20)", example 12345678.
    #[test]
    fn code_is_up_to_20_digits() {
        for good in ["12345678", "1", &"9".repeat(20)] {
            assert_eq!(check_payee(&code(good)), Ok(()), "{good:?}");
        }
        for bad in [
            "",
            &"9".repeat(21),
            "1234567a",
            " 12345678",
            "1234 5678",
            "١٢٣",
        ] {
            assert!(check_payee(&code(bad)).is_err(), "{bad:?}");
        }
        // No code is fine: the bank takes the company's details.
        assert_eq!(
            check_payee(&Payee::Iban(IbanPayee::new(Iban::new(
                "UA213223130000026007233566001"
            )))),
            Ok(())
        );
    }

    // The spec: "Номер картки отримувача (13–19 цифр, контрольна цифра Луна)". The
    // Luhn-valid numbers were made by a separate script, not by this code.
    #[test]
    fn card_is_13_to_19_digits_with_a_luhn_check_digit() {
        for good in [
            "4441111111111112",
            "4111111111119",       // 13
            "4111111111111111110", // 19
        ] {
            assert_eq!(check_payee(&card(good)), Ok(()), "{good:?}");
        }
        for bad in [
            // The spec's own example fails the Luhn check the spec requires.
            "4441111111111111",
            "411111111117",         // 12 digits, Luhn-valid
            "41111111111111111115", // 20 digits, Luhn-valid
            "4441 1111 1111 1112",
            "4441-1111-1111-1112",
            "444111111111111a",
            "",
        ] {
            assert!(check_payee(&card(bad)).is_err(), "{bad:?}");
        }
    }

    // The spec: "0XXXXXXXXX або 380XXXXXXXXX", example 380501234567.
    #[test]
    fn phone_is_0_and_9_digits_or_380_and_9_digits() {
        for good in ["380501234567", "0501234567"] {
            assert_eq!(check_payee(&phone(good)), Ok(()), "{good:?}");
        }
        for bad in [
            "",
            "+380501234567",
            "38050123456",   // 11
            "3805012345678", // 13
            "050123456",     // 9
            "05012345678",   // 11
            "1501234567",    // 10, not 0 first
            "381501234567",  // 12, not 380 first
            "380 50 123 45 67",
            "050-123-45-67",
            "050123456a",
        ] {
            assert!(check_payee(&phone(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn messages_never_quote_the_value() {
        for (payee, value) in [
            (card("4441111111111111"), "4441111111111111"),
            (phone("+380501234567"), "380501234567"),
            (iban("UA21322313000002600723356600"), "UA2132"),
            (code("1234567a"), "1234567"),
        ] {
            let message = check_payee(&payee).unwrap_err();
            assert!(!message.contains(value), "{message}");
        }
    }
}

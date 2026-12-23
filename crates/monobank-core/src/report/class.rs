//! What a report may say about an unknown enum value: its character class and length on
//! the wire, the value itself only in the local link and warn, and only when it is a
//! plain short word. The rules are go-monobank-sdk's (`internal/undoc/report.go`,
//! `enumClass` and `enumValueShown`), agreed in #127 on 2026-12-18.

/// The longest length a payload gives, in Unicode scalar values.
pub(crate) const MAX_ENUM_LENGTH: usize = 64;

/// The character class of `value`: how it is written, never what it says.
pub(crate) fn enum_class(value: &str) -> &'static str {
    let Some(&first) = value.as_bytes().first() else {
        return "empty";
    };
    let (mut lower, mut upper, mut digit, mut under) = (false, false, false, false);
    for byte in value.bytes() {
        match byte {
            b'a'..=b'z' => lower = true,
            b'A'..=b'Z' => upper = true,
            b'0'..=b'9' => digit = true,
            b'_' => under = true,
            _ => return "other",
        }
    }
    // The first rule that matches decides.
    if digit && !lower && !upper && !under {
        "digits"
    } else if under && lower && !upper {
        "snake_case"
    } else if under && upper && !lower {
        "SCREAMING_SNAKE_CASE"
    } else if under {
        "other"
    } else if !upper {
        "lowercase"
    } else if !lower {
        "UPPERCASE"
    } else if first.is_ascii_lowercase() {
        "camelCase"
    } else if first.is_ascii_uppercase() {
        "PascalCase"
    } else {
        "other"
    }
}

/// The length a payload gives: Unicode scalar values (Go counts runes), at most 64.
pub(crate) fn enum_length(value: &str) -> usize {
    value
        .chars()
        .take(MAX_ENUM_LENGTH + 1)
        .count()
        .min(MAX_ENUM_LENGTH)
}

/// Whether the local link and warn may show `value`: not empty, at most 32 bytes, only
/// ASCII letters, digits and `_`, fewer than 5 digits. The payload never carries it.
pub(crate) fn shown(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && value.bytes().filter(u8::is_ascii_digit).count() < 5
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_follows_the_agreed_rules() {
        // The table of the 2026-12-18 comment in #127, then one case per rule.
        for (value, class) in [
            ("abc1", "lowercase"),
            ("A", "UPPERCASE"),
            ("Ab", "PascalCase"),
            ("_", "other"),
            ("a_", "snake_case"),
            ("12_a", "snake_case"),
            ("A_", "SCREAMING_SNAKE_CASE"),
            ("a_B", "other"),
            ("1_", "other"),
            ("1aB", "other"),
            // Rule 1: empty.
            ("", "empty"),
            // Rule 2: any byte outside a-z, A-Z, 0-9, _ decides at once.
            ("нова", "other"),
            ("new-card", "other"),
            ("a.b", "other"),
            ("a b", "other"),
            ("A\n", "other"),
            ("é", "other"),
            // Rule 3, in order.
            ("123", "digits"),
            ("0", "digits"),
            ("new_card", "snake_case"),
            ("NEW_CARD", "SCREAMING_SNAKE_CASE"),
            ("NEW_CARD_2", "SCREAMING_SNAKE_CASE"),
            ("_a", "snake_case"),
            ("__", "other"),
            ("lowercase", "lowercase"),
            ("a1", "lowercase"),
            ("UPPER", "UPPERCASE"),
            ("A1", "UPPERCASE"),
            ("newCard", "camelCase"),
            ("newCard2", "camelCase"),
            ("NewCard", "PascalCase"),
            ("1Ab", "other"),
        ] {
            assert_eq!(enum_class(value), class, "{value:?}");
        }
    }

    #[test]
    fn the_length_counts_scalar_values_up_to_64() {
        assert_eq!(enum_length(""), 0);
        assert_eq!(enum_length("newCard"), 7);
        // Two bytes each, one scalar value each.
        assert_eq!(enum_length(&"ї".repeat(3)), 3);
        assert_eq!(enum_length(&"ї".repeat(64)), 64);
        assert_eq!(enum_length(&"ї".repeat(65)), 64);
        assert_eq!(enum_length(&"a".repeat(1000)), 64);
        assert_eq!(MAX_ENUM_LENGTH, 64);
    }

    #[test]
    fn only_a_plain_short_word_is_shown() {
        for value in [
            "newCard",
            "A1_b2_c34",
            "abcdefghijklmnopqrstuvwxyz1234_X",
            "_",
            "1234",
        ] {
            assert!(shown(value), "{value:?}");
        }
        for value in [
            "",
            // Five digits: looks like an id or an amount.
            "A1_b2_c345",
            "12345",
            // 33 bytes.
            "abcdefghijklmnopqrstuvwxyz1234_XX",
            "new-card",
            "нова",
            "a\n",
            "a b",
        ] {
            assert!(!shown(value), "{value:?}");
        }
    }
}

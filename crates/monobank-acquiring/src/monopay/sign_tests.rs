//! The expected values come from go-monobank-sdk #328 (`acquiring/monopay_sign_test.go`,
//! `monopay_sign_internal_test.go`), from RFC 6979 appendix A.2.5 and from the widget
//! page of the docs; none of them was produced by this code.

use p256::ecdsa::signature::Verifier as _;
use p256::ecdsa::{DerSignature, Signature, SigningKey, VerifyingKey};
use proptest::prelude::*;

use super::*;
use crate::Error;

/// The P-256 key of RFC 6979, appendix A.2.5.
const RFC_D: &str = "C9AFA9D845BA75166B5C215767B1D6934E50C3DB36E89B127B8A622B120F6721";

/// The request id and the order of the widget page
/// (<https://monobank.ua/api-docs/acquiring/methods/monopay/docs--js-widget>).
const REQUEST_ID: &str = "unique_request_id_12345";
const ORDER: &str = r#"{"amount":5000,"ccy":980}"#;

/// The RFC 6979 key as SEC1 and as PKCS#8, written by Python's `cryptography` 51.
const RFC_SEC1: &str = "-----BEGIN EC PRIVATE KEY-----
MHcCAQEEIMmvqdhFunUWa1whV2ex1pNOUMPbNuibEnuKYisSD2choAoGCCqGSM49
AwEHoUQDQgAEYP7UuiVanTHJYet0xjVtaMBJuJI7Yfps5mliLmDyn7Z5A/4QCLi8
maQa6elWKLxk8vGyDC1+n1F3o8KU1EYimQ==
-----END EC PRIVATE KEY-----
";
const RFC_PKCS8: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgya+p2EW6dRZrXCFX
Z7HWk05Qw9s26JsSe4piKxIPZyGhRANCAARg/tS6JVqdMclh63TGNW1owEm4kjth
+mzmaWIuYPKftnkD/hAIuLyZpBrp6VYovGTy8bIMLX6fUXejwpTURiKZ
-----END PRIVATE KEY-----
";
/// Another P-256 key (PKCS#8).
const OTHER_PKCS8: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgC64SiIYGAhkSJ4ZR
ueEMmr1aoW6724IeRjNjt+AGIf+hRANCAAQ/+iZdUf1QOhJsJtUI83CAmqZxhNBU
apfSuksGM3OFDnZwoQxJgR5Cpm6dBJ5jDaghQRJaLebGieMcM8cDXQs6
-----END PRIVATE KEY-----
";
/// What `openssl ecparam -name prime256v1 -genkey` writes before the key.
const EC_PARAMETERS: &str =
    "-----BEGIN EC PARAMETERS-----\nBggqhkjOPQMBBw==\n-----END EC PARAMETERS-----\n";

fn rfc_key() -> MonopaySigningKey {
    let d: Vec<u8> = (0..RFC_D.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&RFC_D[i..i + 2], 16).unwrap())
        .collect();
    MonopaySigningKey {
        signing: SigningKey::from_slice(&d).unwrap(),
    }
}

fn invalid_request(err: &Error) -> &str {
    match err {
        Error::InvalidRequest(e) => e.message(),
        other => panic!("expected InvalidRequest, got {other:?}"),
    }
}

/// Go's `TestSignMonoPayOrderVectors`. Signing is deterministic (RFC 6979), so the
/// signatures must match byte for byte; they are also verified below.
#[test]
fn signs_as_go_does() {
    let cases = [
        (
            ORDER,
            "eyJhbW91bnQiOjUwMDAsImNjeSI6OTgwfQ==",
            "MEUCIAyWGt/9UWn7iNeVIOPJzfayN01hg17E/d2zMB/i0qSWAiEAn5DVE+4HdNLyN2+9riN+Df5Wqn0Ulsj1+cwy0e7tR7g=",
        ),
        (
            r#"{"amount":5000,"ccy":980,"merchantPaymInfo":{"reference":"84d0070ee4e44667b31371d8f8813947","destination":"Покупка щастя","comment":"Покупка щастя"}}"#,
            "eyJhbW91bnQiOjUwMDAsImNjeSI6OTgwLCJtZXJjaGFudFBheW1JbmZvIjp7InJlZmVyZW5jZSI6Ijg0ZDAwNzBlZTRlNDQ2NjdiMzEzNzFkOGY4ODEzOTQ3IiwiZGVzdGluYXRpb24iOiLQn9C+0LrRg9C/0LrQsCDRidCw0YHRgtGPIiwiY29tbWVudCI6ItCf0L7QutGD0L/QutCwINGJ0LDRgdGC0Y8ifX0=",
            "MEQCIHxCQxqtlkqbEjYwaPW7wdPRPvu2vVJ+XBusJ+G/he30AiA5Y0FtskB4TV9kB/qTiCvvk6Fg+kus5tq1BIUXdACfFg==",
        ),
        (
            r#"{"amount":5000,"ccy":980,"merchantPaymInfo":{"reference":"order_123456","destination":"Покупка товарів","comment":"Оплата замовлення"}}"#,
            "eyJhbW91bnQiOjUwMDAsImNjeSI6OTgwLCJtZXJjaGFudFBheW1JbmZvIjp7InJlZmVyZW5jZSI6Im9yZGVyXzEyMzQ1NiIsImRlc3RpbmF0aW9uIjoi0J/QvtC60YPQv9C60LAg0YLQvtCy0LDRgNGW0LIiLCJjb21tZW50Ijoi0J7Qv9C70LDRgtCwINC30LDQvNC+0LLQu9C10L3QvdGPIn19",
            "MEYCIQCJQ0vfi19rnd8Ak0gyViAcLYL7VxC4oYd+E1qr5RQJNQIhAJivZtVvvNgmSDzXmTpfu5nRdO7KjU1s0kSCo2NSMvhR",
        ),
    ];
    let key = rfc_key();
    for (payload, payload_base64, signature) in cases {
        let got = key.sign_order(REQUEST_ID, payload).unwrap();
        assert_eq!(got.signature, signature, "{payload}");
        assert_eq!(got.request_id.as_str(), REQUEST_ID);
        assert_eq!(got.payload_base64, payload_base64, "{payload}");
        assert!(verifies(
            &key,
            &[payload.as_bytes(), REQUEST_ID.as_bytes()].concat(),
            &got
        ));
    }
}

/// Go's `TestSignMonoPayRFC6979`: r and s of RFC 6979 A.2.5 (P-256, SHA-256). The
/// split between payload and request id shows that nothing is put between them.
#[test]
fn signs_the_rfc6979_vectors() {
    let key = rfc_key();
    for (payload, request_id, r, s) in [
        (
            "sample",
            "",
            "EFD48B2AACB6A8FD1140DD9CD45E81D69D2C877B56AAF991C34D0EA84EAF3716",
            "F7CB1C942D657C41D436C7A1B6E29F65F3E900DBB9AFF4064DC4AB2F843ACDA8",
        ),
        (
            "sam",
            "ple",
            "EFD48B2AACB6A8FD1140DD9CD45E81D69D2C877B56AAF991C34D0EA84EAF3716",
            "F7CB1C942D657C41D436C7A1B6E29F65F3E900DBB9AFF4064DC4AB2F843ACDA8",
        ),
        (
            "te",
            "st",
            "F1ABB023518351CD71D881567B1EA663ED3EFCF6C5132B354F28D3B0B7D38367",
            "019F4113742A2B14BD25926B49C649155F267E60D3814B4C0CC84250E46F0083",
        ),
    ] {
        let der = key.sign_parts(payload.as_bytes(), request_id.as_bytes());
        let sig = Signature::from_der(&der).unwrap();
        let (got_r, got_s) = sig.split_bytes();
        assert_eq!(hex_upper(&got_r), r, "{payload}+{request_id}");
        assert_eq!(hex_upper(&got_s), s, "{payload}+{request_id}");
    }
}

fn hex_upper(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

fn verifies(key: &MonopaySigningKey, message: &[u8], order: &MonopaySignedOrder) -> bool {
    let der = STANDARD.decode(&order.signature).unwrap();
    let sig = DerSignature::from_bytes(&der).unwrap();
    let public: &VerifyingKey = key.signing.verifying_key();
    public.verify(message, &sig).is_ok()
}

#[test]
fn serializes_with_the_names_of_monopay_init() {
    let order = rfc_key().sign_order("r", "{}").unwrap();
    let json = serde_json::to_value(&order).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "signature": order.signature,
            "requestId": "r",
            "payloadBase64": "e30=",
        })
    );
}

#[test]
fn debug_shows_only_the_request_id() {
    let payload = r#"{"amount":5000,"merchantPaymInfo":{"customerEmails":["buyer@example.com"]}}"#;
    let order = rfc_key().sign_order(REQUEST_ID, payload).unwrap();
    for out in [format!("{order:?}"), format!("{order:#?}")] {
        assert!(out.contains(REQUEST_ID), "{out}");
        for hidden in [&order.signature, &order.payload_base64, "buyer@example.com"] {
            assert!(!out.contains(hidden), "{out}");
        }
    }
    let key = format!("{:?}", rfc_key());
    assert_eq!(key, "MonopaySigningKey(***)");
}

#[test]
fn refuses_a_bad_request_id_or_payload_without_quoting_it() {
    let key = rfc_key();
    for (name, request_id, payload) in [
        ("empty request id", "", ORDER),
        ("empty payload", REQUEST_ID, ""),
        ("not JSON", REQUEST_ID, "{secret}"),
        ("cut JSON", REQUEST_ID, r#"{"secret":1"#),
        ("two objects", REQUEST_ID, r#"{"secret":1}{}"#),
        ("array", REQUEST_ID, r#"["secret"]"#),
        ("string", REQUEST_ID, r#""secret""#),
        ("null", REQUEST_ID, "null"),
        ("newline at the end", REQUEST_ID, "{\"secret\":1}\n"),
        ("trailing space", REQUEST_ID, "{\"secret\":1} "),
        ("leading space", REQUEST_ID, " {\"secret\":1}"),
        ("byte order mark", REQUEST_ID, "\u{feff}{\"secret\":1}"),
    ] {
        let err = key.sign_order(request_id, payload).unwrap_err();
        let message = invalid_request(&err);
        assert!(!err.to_string().contains("secret"), "{name}: {err}");
        if name == "empty request id" {
            assert!(message.contains("request id"), "{name}: {message}");
        } else {
            assert!(message.contains("order"), "{name}: {message}");
        }
    }
}

#[test]
fn reads_the_key_from_pem() {
    let want = rfc_key().signing.verifying_key().to_owned();
    for (name, pem) in [
        ("SEC1", RFC_SEC1.to_owned()),
        (
            "SEC1 after EC PARAMETERS",
            format!("{EC_PARAMETERS}{RFC_SEC1}"),
        ),
        ("PKCS#8", RFC_PKCS8.to_owned()),
        (
            "text around the blocks",
            format!("Key:\n{EC_PARAMETERS}\n{RFC_PKCS8}\nend\n"),
        ),
        ("first of two keys", format!("{RFC_SEC1}{OTHER_PKCS8}")),
        ("CRLF", RFC_SEC1.replace('\n', "\r\n")),
        (
            "encrypted PKCS#8, then a key",
            format!("{ENCRYPTED_PKCS8}{RFC_SEC1}"),
        ),
        (
            "cut block, then a key",
            format!("-----BEGIN EC PRIVATE KEY-----\nAAAA\n{RFC_PKCS8}"),
        ),
    ] {
        let key = MonopaySigningKey::from_pem(&pem).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(key.signing.verifying_key(), &want, "{name}");
        // The parsed key signs as the RFC key does.
        assert_eq!(
            key.sign_order(REQUEST_ID, ORDER).unwrap(),
            rfc_key().sign_order(REQUEST_ID, ORDER).unwrap(),
            "{name}"
        );
    }
}

/// [`RFC_SEC1`] and [`RFC_PKCS8`] wrapped at 76 characters (as Java's MIME encoder
/// writes) and on one line, made with coreutils' `base64 -w 76` and `base64 -w 0` of
/// the same bytes.
const RFC_SEC1_76: &str = "-----BEGIN EC PRIVATE KEY-----
MHcCAQEEIMmvqdhFunUWa1whV2ex1pNOUMPbNuibEnuKYisSD2choAoGCCqGSM49AwEHoUQDQgAE
YP7UuiVanTHJYet0xjVtaMBJuJI7Yfps5mliLmDyn7Z5A/4QCLi8maQa6elWKLxk8vGyDC1+n1F3
o8KU1EYimQ==
-----END EC PRIVATE KEY-----
";
const RFC_SEC1_ONE_LINE: &str = "-----BEGIN EC PRIVATE KEY-----
MHcCAQEEIMmvqdhFunUWa1whV2ex1pNOUMPbNuibEnuKYisSD2choAoGCCqGSM49AwEHoUQDQgAEYP7UuiVanTHJYet0xjVtaMBJuJI7Yfps5mliLmDyn7Z5A/4QCLi8maQa6elWKLxk8vGyDC1+n1F3o8KU1EYimQ==
-----END EC PRIVATE KEY-----
";
const RFC_PKCS8_76: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgya+p2EW6dRZrXCFXZ7HWk05Qw9s2
6JsSe4piKxIPZyGhRANCAARg/tS6JVqdMclh63TGNW1owEm4kjth+mzmaWIuYPKftnkD/hAIuLyZ
pBrp6VYovGTy8bIMLX6fUXejwpTURiKZ
-----END PRIVATE KEY-----
";
const RFC_PKCS8_ONE_LINE: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgya+p2EW6dRZrXCFXZ7HWk05Qw9s26JsSe4piKxIPZyGhRANCAARg/tS6JVqdMclh63TGNW1owEm4kjth+mzmaWIuYPKftnkD/hAIuLyZpBrp6VYovGTy8bIMLX6fUXejwpTURiKZ
-----END PRIVATE KEY-----
";

#[test]
fn a_key_wrapped_at_76_or_on_one_line_is_the_same_key() {
    let want = rfc_key().sign_order(REQUEST_ID, ORDER).unwrap();
    for (name, pem) in [
        ("SEC1, 76", RFC_SEC1_76.to_owned()),
        ("SEC1, one line", RFC_SEC1_ONE_LINE.to_owned()),
        ("SEC1, 76, CRLF", RFC_SEC1_76.replace('\n', "\r\n")),
        ("PKCS#8, 76", RFC_PKCS8_76.to_owned()),
        ("PKCS#8, one line", RFC_PKCS8_ONE_LINE.to_owned()),
        (
            "SEC1, 76, after EC PARAMETERS",
            format!("{EC_PARAMETERS}{RFC_SEC1_76}"),
        ),
    ] {
        let key = MonopaySigningKey::from_pem(&pem).unwrap_or_else(|e| panic!("{name}: {e}"));
        // RFC 6979: the same key gives the same signature.
        assert_eq!(key.sign_order(REQUEST_ID, ORDER).unwrap(), want, "{name}");
    }
}

#[test]
fn a_broken_body_is_refused_whatever_the_wrapping() {
    let edit = |pem: &str, from: &str, to: &str| {
        assert!(pem.contains(from), "{from:?} is not in the key");
        pem.replacen(from, to, 1)
    };
    // The first line is 76 characters, the rest are 64.
    let body = RFC_SEC1_ONE_LINE.lines().nth(1).unwrap();
    let (first, rest) = body.split_at(76);
    let rest: Vec<&str> = (0..rest.len())
        .step_by(64)
        .map(|i| &rest[i..rest.len().min(i + 64)])
        .collect();
    let two_widths = format!(
        "-----BEGIN EC PRIVATE KEY-----\n{first}\n{}\n-----END EC PRIVATE KEY-----\n",
        rest.join("\n")
    );
    for (name, pem) in [
        // A character outside base64.
        ("76, bad character", edit(RFC_SEC1_76, "MHc", "MH!")),
        (
            "one line, bad character",
            edit(RFC_SEC1_ONE_LINE, "MHc", "MH!"),
        ),
        // Cut short: the DER inside is incomplete.
        ("one line, cut", edit(RFC_SEC1_ONE_LINE, "o8KU1EYimQ==", "")),
        ("lines of two widths", two_widths),
        ("blank line", edit(RFC_SEC1_76, "\nYP7U", "\n\nYP7U")),
    ] {
        assert!(
            matches!(
                MonopaySigningKey::from_pem(&pem),
                Err(MonopayKeyError::Malformed)
            ),
            "{name}"
        );
    }
}

/// openssl's two forms of a key with a passphrase.
const ENCRYPTED_SEC1: &str = "-----BEGIN EC PRIVATE KEY-----
Proc-Type: 4,ENCRYPTED
DEK-Info: AES-128-CBC,D6A8CF8EC10DC241D918730072FDEDA6

uSR/ibW5AH8IAroeUcryNm8oFH0xDt94NFdpiJlwGrBx4qlkdPckikOQTXzEi89u
yTf+0PSlFPw1IH6yjHNjE/NuhY0tNra+VJfu5HAPyKbw99X8CBWQGqhu48+8b36/
aCma6qv5zxP/G/U+cipIriOQQbGn08ekHnjf0maUAFU=
-----END EC PRIVATE KEY-----
";
const ENCRYPTED_PKCS8: &str = "-----BEGIN ENCRYPTED PRIVATE KEY-----
c2VjcmV0
-----END ENCRYPTED PRIVATE KEY-----
";

#[test]
fn refuses_an_encrypted_key() {
    for pem in [
        ENCRYPTED_SEC1.to_owned(),
        format!("{EC_PARAMETERS}{ENCRYPTED_SEC1}"),
        ENCRYPTED_PKCS8.to_owned(),
    ] {
        assert!(matches!(
            MonopaySigningKey::from_pem(&pem),
            Err(MonopayKeyError::Encrypted)
        ));
    }
}

#[test]
fn refuses_a_bad_key() {
    // `secret` in base64; no error may quote it.
    const SECRET_B64: &str = "c2VjcmV0";
    let block = |label: &str, body: &str| {
        format!("-----BEGIN {label}-----\n{body}\n-----END {label}-----\n")
    };
    type Case = (&'static str, String, fn(&MonopayKeyError) -> bool);
    let cases: Vec<Case> = vec![
        ("empty", String::new(), |e| {
            matches!(e, MonopayKeyError::NotFound)
        }),
        ("not PEM", "secret".into(), |e| {
            matches!(e, MonopayKeyError::NotFound)
        }),
        (
            "cut PEM",
            RFC_SEC1.replace("-----END EC PRIVATE KEY-----\n", ""),
            |e| matches!(e, MonopayKeyError::NotFound),
        ),
        ("only EC PARAMETERS", EC_PARAMETERS.into(), |e| {
            matches!(e, MonopayKeyError::NotFound)
        }),
        (
            "public key",
            "-----BEGIN PUBLIC KEY-----
MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEYP7UuiVanTHJYet0xjVtaMBJuJI7
Yfps5mliLmDyn7Z5A/4QCLi8maQa6elWKLxk8vGyDC1+n1F3o8KU1EYimQ==
-----END PUBLIC KEY-----
"
            .into(),
            |e| matches!(e, MonopayKeyError::NotFound),
        ),
        ("PKCS#1 RSA", block("RSA PRIVATE KEY", SECRET_B64), |e| {
            matches!(e, MonopayKeyError::NotFound)
        }),
        ("broken SEC1", block("EC PRIVATE KEY", SECRET_B64), |e| {
            matches!(e, MonopayKeyError::Malformed)
        }),
        ("broken PKCS#8", block("PRIVATE KEY", SECRET_B64), |e| {
            matches!(e, MonopayKeyError::Malformed)
        }),
        (
            "broken key, then key",
            format!("{}{RFC_SEC1}", block("EC PRIVATE KEY", SECRET_B64)),
            |e| matches!(e, MonopayKeyError::Malformed),
        ),
        (
            "SEC1 P-384",
            "-----BEGIN EC PRIVATE KEY-----
MIGkAgEBBDAlA2hKKEfj/R1W6jx/VSGh79xLRZO9Tw63XW0zTl3p+jIClVqmHfx1
lYEtcJ5UFIqgBwYFK4EEACKhZANiAASh3gjYlMhuAg50UtPP1+pRMK88ZEiK6UUh
GGW4FiNITT9+K1Pvrpk8FsIkxbzNJZETD6rSS9Sw5vcfF2mOxl0nyClbmfk8Di5I
zspuS0iZpSR3yYKo1lCLg7q7lzuTShA=
-----END EC PRIVATE KEY-----
"
            .into(),
            |e| matches!(e, MonopayKeyError::WrongCurve),
        ),
        (
            "PKCS#8 P-384",
            "-----BEGIN PRIVATE KEY-----
MIG2AgEAMBAGByqGSM49AgEGBSuBBAAiBIGeMIGbAgEBBDAlA2hKKEfj/R1W6jx/
VSGh79xLRZO9Tw63XW0zTl3p+jIClVqmHfx1lYEtcJ5UFIqhZANiAASh3gjYlMhu
Ag50UtPP1+pRMK88ZEiK6UUhGGW4FiNITT9+K1Pvrpk8FsIkxbzNJZETD6rSS9Sw
5vcfF2mOxl0nyClbmfk8Di5IzspuS0iZpSR3yYKo1lCLg7q7lzuTShA=
-----END PRIVATE KEY-----
"
            .into(),
            |e| matches!(e, MonopayKeyError::WrongCurve),
        ),
        (
            "PKCS#8 secp256k1",
            "-----BEGIN PRIVATE KEY-----
MIGEAgEAMBAGByqGSM49AgEGBSuBBAAKBG0wawIBAQQgR4YH3urtk86VYeTPzPgd
8tVbIwwMLdUdVHR/uo9hWXyhRANCAAQ3fuhRjX5oe21jIxBCztHGLiC3n91M0jhA
1Hw9wcsSAw6sG13OO6lwlCnn+eSS29GOSIDfqt3gyn2Oz1VqEwDK
-----END PRIVATE KEY-----
"
            .into(),
            |e| matches!(e, MonopayKeyError::WrongCurve),
        ),
        (
            "PKCS#8 Ed25519",
            "-----BEGIN PRIVATE KEY-----
MC4CAQAwBQYDK2VwBCIEIM0AedEgCp5uw9kHCsmZ3k9aptEEb5goYizgTKhy9nsE
-----END PRIVATE KEY-----
"
            .into(),
            |e| matches!(e, MonopayKeyError::WrongCurve),
        ),
        (
            // The RFC key with the public key of d = 12345 stored next to it.
            "another public key",
            "-----BEGIN EC PRIVATE KEY-----
MHcCAQEEIMmvqdhFunUWa1whV2ex1pNOUMPbNuibEnuKYisSD2choAoGCCqGSM49
AwEHoUQDQgAEJu/OvQ7p40pmkYfhizqRIrL3M5RbZJzJ+fkh6fna2BKQI4venMe7
Mw0VDGdwTdJa5wVSBXRLbzG/QHB0WHLQ5g==
-----END EC PRIVATE KEY-----
"
            .into(),
            |e| matches!(e, MonopayKeyError::PublicKeyMismatch),
        ),
        (
            // SEC1 alone that does not name its curve: Go's x509 refuses it too.
            "SEC1 without a curve",
            "-----BEGIN EC PRIVATE KEY-----
MGsCAQEEIMmvqdhFunUWa1whV2ex1pNOUMPbNuibEnuKYisSD2choUQDQgAEYP7U
uiVanTHJYet0xjVtaMBJuJI7Yfps5mliLmDyn7Z5A/4QCLi8maQa6elWKLxk8vGy
DC1+n1F3o8KU1EYimQ==
-----END EC PRIVATE KEY-----
"
            .into(),
            |e| matches!(e, MonopayKeyError::WrongCurve),
        ),
    ];
    for (name, pem, expected) in cases {
        let err = MonopaySigningKey::from_pem(&pem).unwrap_err();
        assert!(expected(&err), "{name}: {err:?}");
        assert!(!err.to_string().contains("secret"), "{name}: {err}");
        assert!(!format!("{err:?}").contains("secret"), "{name}: {err:?}");
    }
}

proptest! {
    // Each case derives a key and verifies five signatures; Go runs 50.
    #![proptest_config(ProptestConfig::with_cases(50))]

    /// Go's `TestSignMonoPayOrderProperties`: the caller's bytes are signed and encoded
    /// unchanged (inner whitespace, key order, escapes); every byte of payload and
    /// request id is covered by the signature; signing is deterministic.
    #[test]
    fn signs_the_exact_bytes(
        d in prop::array::uniform32(any::<u8>()),
        // Not blank: `sign_order` refuses that.
        request_id in "[ -~]{0,20}[!-~][ -~]{0,19}",
        comment in "[a-zA-Zа-яґ0-9 <>&]{0,30}",
    ) {
        let Ok(signing) = SigningKey::from_slice(&d) else { return Ok(()) };
        let key = MonopaySigningKey { signing };
        let payload = format!(r#"{{ "comment":"<{comment}> & \u003c ґ",  "amount" : 1}}"#);

        let got = key.sign_order(request_id.as_str(), &payload).unwrap();
        prop_assert_eq!(got.request_id.as_str(), request_id.as_str());
        prop_assert_eq!(STANDARD.decode(&got.payload_base64).unwrap(), payload.as_bytes());

        let message = [payload.as_bytes(), request_id.as_bytes()].concat();
        prop_assert!(verifies(&key, &message, &got));
        for i in [0, payload.len() - 1, payload.len(), message.len() - 1] {
            let mut changed = message.clone();
            changed[i] ^= 1;
            prop_assert!(!verifies(&key, &changed, &got), "byte {} is not signed", i);
        }
        prop_assert_eq!(key.sign_order(request_id.as_str(), &payload).unwrap(), got);
    }
}

/// A server signs many orders with one key.
#[test]
fn one_key_signs_from_many_threads() {
    let key = std::sync::Arc::new(rfc_key());
    let want = key.sign_order(REQUEST_ID, ORDER).unwrap();
    let handles: Vec<_> = (0..16)
        .map(|_| {
            let key = std::sync::Arc::clone(&key);
            std::thread::spawn(move || key.sign_order(REQUEST_ID, ORDER).unwrap())
        })
        .collect();
    for handle in handles {
        assert_eq!(handle.join().unwrap(), want);
    }
}

/// A throwaway P-256 key as Python `ecdsa` 0.19.2 writes it with
/// `to_pem(format="pkcs8")`: version 1 (v2) without the outer public key, base64 at 76
/// characters.
const ECDSA_V2_NO_PUBLIC: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEBMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgloBrrsrlhu3uebGrJ60aWKZk8Be5
U2JvFR1OP2Ie2tWhRANCAAR2o59ycLT7hymCtmcM3fiHxc20BIJyXefYDxw/LQngjp5YMlqJ3wlm
5sQtnOBIPrYSonFqsPDdK2soYUo5W+5j
-----END PRIVATE KEY-----
";
/// The same key after `openssl pkcs8 -topk8 -nocrypt`: version 0.
const ECDSA_V1: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgloBrrsrlhu3uebGr
J60aWKZk8Be5U2JvFR1OP2Ie2tWhRANCAAR2o59ycLT7hymCtmcM3fiHxc20BIJy
XefYDxw/LQngjp5YMlqJ3wlm5sQtnOBIPrYSonFqsPDdK2soYUo5W+5j
-----END PRIVATE KEY-----
";
/// The same key after `openssl ec -conv_form hybrid` (SEC1; the point starts with
/// 0x07), and that file after `openssl pkcs8 -topk8 -nocrypt`.
const HYBRID_SEC1: &str = "-----BEGIN EC PRIVATE KEY-----
MHcCAQEEIJaAa67K5Ybt7nmxqyetGlimZPAXuVNibxUdTj9iHtrVoAoGCCqGSM49
AwEHoUQDQgAHdqOfcnC0+4cpgrZnDN34h8XNtASCcl3n2A8cPy0J4I6eWDJaid8J
ZubELZzgSD62EqJxarDw3StrKGFKOVvuYw==
-----END EC PRIVATE KEY-----
";
const HYBRID_PKCS8: &str = "-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgloBrrsrlhu3uebGr
J60aWKZk8Be5U2JvFR1OP2Ie2tWhRANCAAd2o59ycLT7hymCtmcM3fiHxc20BIJy
XefYDxw/LQngjp5YMlqJ3wlm5sQtnOBIPrYSonFqsPDdK2soYUo5W+5j
-----END PRIVATE KEY-----
";
/// [`ECDSA_V2_NO_PUBLIC`] with the outer `[1]` public key added in the hybrid form. No
/// tool at hand writes it, so it was assembled byte by byte; `openssl pkey` loads it.
const HYBRID_OUTER: &str = "-----BEGIN PRIVATE KEY-----
MIHLAgEBMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgloBrrsrlhu3uebGr
J60aWKZk8Be5U2JvFR1OP2Ie2tWhRANCAAR2o59ycLT7hymCtmcM3fiHxc20BIJy
XefYDxw/LQngjp5YMlqJ3wlm5sQtnOBIPrYSonFqsPDdK2soYUo5W+5jgUIAB3aj
n3JwtPuHKYK2Zwzd+IfFzbQEgnJd59gPHD8tCeCOnlgyWonfCWbmxC2c4Eg+thKi
cWqw8N0rayhhSjlb7mM=
-----END PRIVATE KEY-----
";

/// `pem`'s single block with its PKCS#8 version set to `version`.
fn with_version(pem: &str, version: u8) -> String {
    use p256::pkcs8::der::pem;
    let (_, mut der) = pem::decode_vec(pem.as_bytes()).unwrap();
    // SEQUENCE header (0x30 0x81 len), then INTEGER 0x02 0x01 version.
    assert_eq!(&der[..2], &[0x30, 0x81]);
    assert_eq!(&der[3..5], &[0x02, 0x01]);
    der[5] = version;
    pem::encode_string("PRIVATE KEY", pem::LineEnding::LF, &der).unwrap()
}

/// [`ECDSA_V1`] as a v2 key with `public` as its outer `[1]` public key (the encoder
/// sets the version to 1).
fn v2_with_public(public: &[u8]) -> String {
    use p256::pkcs8::der::Encode as _;
    use p256::pkcs8::der::asn1::BitStringRef;
    use p256::pkcs8::der::pem;
    let (_, der) = pem::decode_vec(ECDSA_V1.as_bytes()).unwrap();
    let mut info = PrivateKeyInfoRef::from_der(&der).unwrap();
    info.public_key = Some(BitStringRef::from_bytes(public).unwrap());
    pem::encode_string("PRIVATE KEY", pem::LineEnding::LF, &info.to_der().unwrap()).unwrap()
}

#[test]
fn a_v2_pkcs8_without_a_public_key_loads_as_its_v1_file() {
    let v1 = MonopaySigningKey::from_pem(ECDSA_V1).unwrap();
    let want = v1.signing.verifying_key();
    for (name, pem) in [
        ("ecdsa", ECDSA_V2_NO_PUBLIC.to_owned()),
        ("openssl's, version 1", with_version(ECDSA_V1, 1)),
    ] {
        let v2 = MonopaySigningKey::from_pem(&pem).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(v2.signing.verifying_key(), want, "{name}");
        assert_eq!(
            v2.sign_order(REQUEST_ID, ORDER).unwrap(),
            v1.sign_order(REQUEST_ID, ORDER).unwrap(),
            "{name}"
        );
    }
}

#[test]
fn the_other_pkcs8_versions_stay_refused() {
    let err = |pem: &str| MonopaySigningKey::from_pem(pem).unwrap_err();
    let own = MonopaySigningKey::from_pem(ECDSA_V1)
        .unwrap()
        .signing
        .verifying_key()
        .to_sec1_point(false)
        .as_bytes()
        .to_vec();
    // The key with its own outer public key loads as v2, and is refused as version 0
    // (as by OpenSSL).
    assert!(MonopaySigningKey::from_pem(&v2_with_public(&own)).is_ok());
    let v1_with_public = with_version(&v2_with_public(&own), 0);
    assert!(
        matches!(err(&v1_with_public), MonopayKeyError::Malformed),
        "{:?}",
        err(&v1_with_public)
    );
    for version in [2, 0xff] {
        assert!(matches!(
            err(&with_version(ECDSA_V1, version)),
            MonopayKeyError::Malformed
        ));
    }
    // A v2 key with another key's outer public key.
    let other = rfc_key()
        .signing
        .verifying_key()
        .to_sec1_point(false)
        .as_bytes()
        .to_vec();
    assert!(matches!(
        err(&v2_with_public(&other)),
        MonopayKeyError::PublicKeyMismatch
    ));
}

#[test]
fn a_hybrid_public_point_is_named_in_the_refusal() {
    for (name, pem) in [
        ("SEC1", HYBRID_SEC1),
        ("PKCS#8, inside SEC1", HYBRID_PKCS8),
        ("PKCS#8, outer", HYBRID_OUTER),
    ] {
        let err = MonopaySigningKey::from_pem(pem).unwrap_err();
        assert!(
            matches!(err, MonopayKeyError::HybridPublicKey),
            "{name}: {err:?}"
        );
        assert_eq!(
            err.to_string(),
            "the public key in the file is in the hybrid form; re-export it \
             (`openssl ec -conv_form uncompressed` or compressed)",
            "{name}"
        );
    }
}

/// [`ECDSA_V1`] as PKCS#8 of `version`, with `extra` DER appended after the private key,
/// the SEQUENCE length fixed.
fn pkcs8_with(version: u8, extra: &[u8]) -> String {
    use p256::pkcs8::der::pem;
    let (_, der) = pem::decode_vec(ECDSA_V1.as_bytes()).unwrap();
    assert_eq!(&der[..2], &[0x30, 0x81]);
    let mut body = der[3..].to_vec();
    body[2] = version;
    body.extend_from_slice(extra);
    let len = u16::try_from(body.len()).unwrap();
    let mut out = match u8::try_from(len) {
        Ok(short) => vec![0x30, 0x81, short],
        Err(_) => [&[0x30, 0x82][..], &len.to_be_bytes()].concat(),
    };
    out.extend_from_slice(&body);
    pem::encode_string("PRIVATE KEY", pem::LineEnding::LF, &out).unwrap()
}

/// `[1]` IMPLICIT BIT STRING of `point`, no unused bits.
fn outer(point: &[u8]) -> Vec<u8> {
    let mut out = vec![0x81, u8::try_from(point.len() + 1).unwrap(), 0];
    out.extend_from_slice(point);
    out
}

fn point_of(key: &MonopaySigningKey) -> Vec<u8> {
    key.signing
        .verifying_key()
        .to_sec1_point(false)
        .as_bytes()
        .to_vec()
}

#[test]
fn odd_pkcs8_structures_stay_malformed() {
    let v1 = MonopaySigningKey::from_pem(ECDSA_V1).unwrap();
    let own = point_of(&v1);
    let other = point_of(&rfc_key());
    // The forms these build on load: v2 without and with its own `[1]`.
    for pem in [pkcs8_with(1, &[]), pkcs8_with(1, &outer(&own))] {
        let key = MonopaySigningKey::from_pem(&pem).unwrap();
        assert_eq!(key.signing.verifying_key(), v1.signing.verifying_key());
    }
    let trailing = [0x04, 0x01, 0x00];
    let mut constructed = outer(&own);
    constructed[0] = 0xa1;
    let mut unused_bit = outer(&own);
    unused_bit[2] = 1;
    let mut long_length = vec![0x81, 0x81];
    long_length.extend_from_slice(&outer(&own)[1..]);
    let after_two = [&[0xa2, 0x00][..], &outer(&other)].concat();
    let two = [outer(&own), outer(&own)].concat();
    for (name, extra) in [
        ("v2 without [1], then an OCTET STRING", trailing.to_vec()),
        (
            "v2 with its [1], then an OCTET STRING",
            [outer(&own), trailing.to_vec()].concat(),
        ),
        ("[1] constructed", constructed),
        ("[1] with an unused bit", unused_bit),
        ("[1] with a length not in its shortest form", long_length),
        ("another key's [1] after a [2]", after_two),
        ("two [1]", two),
    ] {
        let err = MonopaySigningKey::from_pem(&pkcs8_with(1, &extra)).unwrap_err();
        assert!(matches!(err, MonopayKeyError::Malformed), "{name}: {err:?}");
    }
}

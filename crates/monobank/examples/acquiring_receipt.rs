//! The receipt of a paid invoice as a PDF file, the bank e-mailing it to the buyer,
//! and the fiscal checks of a connected cash register. The example of the
//! documentation page `guides/acquiring/receipts`.
//!
//! ```sh
//! export MONO_ACQUIRING_TOKEN=...   # the shop's token: receipts do not work on a test token
//! cargo run -p monobank --features acquiring --example acquiring_receipt -- pdf p2_9ZgpZVsl3 receipt.pdf
//! cargo run -p monobank --features acquiring --example acquiring_receipt -- checks p2_9ZgpZVsl3
//! MONO_ALLOW_RECEIPT_EMAIL=yes-email-a-real-receipt \
//!   cargo run -p monobank --features acquiring --example acquiring_receipt -- send p2_9ZgpZVsl3 buyer@example.com
//! ```
//!
//! The bank's docs say the receipt call does not work with a test token, and a client
//! in `Mode::Test` refuses it, so this program uses the shop's token. It only reads,
//! except `send`, which has the bank e-mail a real receipt to the address given: each
//! run sends one more letter, so it runs only with `MONO_ALLOW_RECEIPT_EMAIL` set to
//! exactly `yes-email-a-real-receipt`.

use std::error::Error;

use monobank::acquiring::{Client, Email, InvoiceId};

const TOKEN_VAR: &str = "MONO_ACQUIRING_TOKEN";
/// `send` mails a real receipt: it needs this variable set to exactly [`EMAIL_CONSENT`].
const EMAIL_CONSENT_VAR: &str = "MONO_ALLOW_RECEIPT_EMAIL";
const EMAIL_CONSENT: &str = "yes-email-a-real-receipt";

// region: decode
/// The bytes of standard base64 (`A-Z a-z 0-9 + /`, padded with `=`), as the bank
/// sends the PDF. A few lines instead of a dependency.
fn decode_base64(text: &str) -> Result<Vec<u8>, String> {
    fn value(byte: u8) -> Option<u32> {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        Some(u32::from(value))
    }
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("base64 comes in groups of four characters".to_owned());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    // The length is a multiple of 4, so nothing is left over.
    let (groups, _) = bytes.as_chunks::<4>();
    let last = groups.len().saturating_sub(1);
    for (index, group) in groups.iter().enumerate() {
        // `=` pads only the end of the last group: `xx==` or `xxx=`.
        let pad = group.iter().rev().take_while(|&&byte| byte == b'=').count();
        if pad > 2 || (pad > 0 && index != last) {
            return Err("misplaced padding".to_owned());
        }
        let mut number = 0_u32;
        for &byte in group.iter().take(4 - pad) {
            let sextet = value(byte).ok_or("a character that is not base64")?;
            number = number << 6 | sextet;
        }
        number <<= 6 * pad;
        let [_, a, b, c] = number.to_be_bytes();
        out.extend_from_slice([a, b, c].get(..3 - pad).unwrap_or_default());
    }
    Ok(out)
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let token =
        std::env::var(TOKEN_VAR).map_err(|_| format!("set {TOKEN_VAR} to the shop's token"))?;
    let client = Client::new(token);
    match args.as_slice() {
        [command, invoice, file] if command == "pdf" => {
            pdf(&client, &InvoiceId::new(invoice.as_str()), file).await
        }
        [command, invoice] if command == "checks" => {
            checks(&client, &InvoiceId::new(invoice.as_str())).await
        }
        [command, invoice, email] if command == "send" => {
            if std::env::var(EMAIL_CONSENT_VAR).as_deref() != Ok(EMAIL_CONSENT) {
                return Err(format!(
                    "send mails a real receipt: set {EMAIL_CONSENT_VAR}={EMAIL_CONSENT}"
                )
                .into());
            }
            // region: send
            // Not repeated by the SDK, although a GET: each request mails the buyer.
            client
                .send_receipt(&InvoiceId::new(invoice.as_str()), &Email::new(email.as_str()))
                .await?;
            println!("the bank is mailing the receipt");
            // endregion
            Ok(())
        }
        _ => Err("usage: acquiring_receipt pdf <invoice> <file> | checks <invoice> | send <invoice> <email>".into()),
    }
}

async fn pdf(client: &Client, invoice: &InvoiceId, file: &str) -> Result<(), Box<dyn Error>> {
    // region: pdf
    let receipt = client.receipt(invoice).await?;
    // `receipt` fails on an answer without the PDF; only `send_receipt` may give none.
    let bytes = decode_base64(&receipt.file.unwrap_or_default())?;
    if !bytes.starts_with(b"%PDF") {
        return Err("the receipt is not a PDF".into());
    }
    std::fs::write(file, &bytes)?;
    println!("{} bytes written to {file}", bytes.len());
    // endregion
    Ok(())
}

async fn checks(client: &Client, invoice: &InvoiceId) -> Result<(), Box<dyn Error>> {
    // region: checks
    // A sale, and a return after each refund; with split payments, one per receiver
    // whose register is connected.
    for check in client.fiscal_checks(invoice).await? {
        println!(
            "{} {}: {} {}",
            check.kind,
            check.id,
            check.status,
            check.tax_url.as_deref().unwrap_or("")
        );
    }
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_groups_and_both_kinds_of_padding_decode() {
        assert_eq!(decode_base64("TWFu").unwrap(), b"Man");
        assert_eq!(decode_base64("TWE=").unwrap(), b"Ma");
        assert_eq!(decode_base64("TQ==").unwrap(), b"M");
        assert_eq!(decode_base64("").unwrap(), b"");
        // The start of every PDF.
        assert_eq!(decode_base64("JVBERi0xLjQ=").unwrap(), b"%PDF-1.4");
        assert_eq!(decode_base64("+/+/").unwrap(), [0xfb, 0xff, 0xbf]);
    }

    #[test]
    fn what_is_not_standard_base64_is_refused() {
        for bad in [
            "TWF", "TW=u", "TQ=", "T===", "TWFu=", "TW-u", "TW_u", "TWFu\n", "ТWFu",
        ] {
            assert!(decode_base64(bad).is_err(), "{bad:?}");
        }
    }
}

//! Paying with card data your own page took: `payment_direct`, and `sync_payment` for
//! merchants with extended access. The example of the "Card data" part of the
//! documentation page `guides/acquiring/saved-cards`.
//!
//! ```sh
//! export MONO_ACQUIRING_TEST_TOKEN=...   # a test token from https://api.monobank.ua/
//! cargo run -p monobank --features acquiring --example acquiring_direct -- direct order-1041 4200
//! cargo run -p monobank --features acquiring --example acquiring_direct -- sync order-1042 4200
//! ```
//!
//! The order number is yours, one per order: it goes to the bank as the payment's
//! `reference`, the only way to find the payment if its answer is lost.
//!
//! Both calls are only for merchants the bank allowed to handle card data (PCI DSS;
//! `sync_payment` through monobank's support). The program pays with the bank's test
//! card number on a client with `Mode::Test` and reads no other token, so it takes no
//! money. A real page would take the number, expiry and CVV from the buyer and keep
//! none of them.

use std::error::Error;

use jiff::civil::Date;
use monobank::acquiring::invoice::{
    CardData, CardNumberType, DirectPaymentRequest, PaymentStatus, SyncCardData,
    SyncPaymentRequest, SyncPaymentSource,
};
use monobank::acquiring::order::MerchantPaymInfo;
use monobank::acquiring::{Client, InitiationKind, Mode, Timestamp};
use monobank::{Currency, Money};

const USAGE: &str = "usage: acquiring_direct direct|sync <order number> <kopiykas>";
const TOKEN_VAR: &str = "MONO_ACQUIRING_TEST_TOKEN";
/// Any number that passes the Luhn check works on a test token (the bank names none).
const TEST_CARD: &str = "4444444444444448";
const TEST_EXPIRY: &str = "1230";
const TEST_CVV: &str = "123";

// region: check
/// What the buyer typed, checked before anything is sent: 13 to 19 digits that pass the
/// Luhn check, an expiry `MMYY` whose month has not ended by `today`, and a CVV of 3
/// digits (4 also for American Express, whose numbers start with 34 or 37). The bank
/// checks again; this only saves the buyer a round trip for a typo.
fn check_card(pan: &str, exp: &str, cvv: &str, today: Date) -> Result<(), &'static str> {
    let digits: Vec<u32> = pan.chars().map_while(|c| c.to_digit(10)).collect();
    if digits.len() != pan.len() || !(13..=19).contains(&digits.len()) {
        return Err("the card number is 13 to 19 digits");
    }
    // From the right, every second digit doubled, less 9 above 9; the sum ends in 0.
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(at, &digit)| match (at % 2, digit * 2) {
            (0, _) => digit,
            (_, doubled) if doubled > 9 => doubled - 9,
            (_, doubled) => doubled,
        })
        .sum();
    if !sum.is_multiple_of(10) {
        return Err("the card number has a typo");
    }
    let all_digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let (month, year) = match (exp.get(..2), exp.get(2..)) {
        (Some(month), Some(year)) if exp.len() == 4 && all_digits(exp) => (month, year),
        _ => return Err("the expiry is MMYY"),
    };
    let (Ok(month @ 1..=12), Ok(year)) = (month.parse::<i8>(), year.parse::<i16>()) else {
        return Err("the expiry is MMYY");
    };
    if (2000 + year, month) < (today.year(), today.month()) {
        return Err("the card has expired");
    }
    let amex = pan.starts_with("34") || pan.starts_with("37");
    match cvv.len() {
        3 if all_digits(cvv) => Ok(()),
        4 if amex && all_digits(cvv) => Ok(()),
        _ => Err("the CVV is 3 digits (4 on an American Express card)"),
    }
}
// endregion

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (command, order, amount) = match args.as_slice() {
        [command, order, amount] => (command.as_str(), order.as_str(), amount.parse::<i64>()?),
        _ => return Err(USAGE.into()),
    };
    if order.trim().is_empty() {
        return Err("the order number is blank".into());
    }
    let token = std::env::var(TOKEN_VAR)
        .map_err(|_| format!("set {TOKEN_VAR} to a test token from api.monobank.ua"))?;
    let client = Client::builder(token).mode(Mode::Test).build()?;
    let today = jiff::tz::TimeZone::UTC.to_datetime(Timestamp::now()).date();
    check_card(TEST_CARD, TEST_EXPIRY, TEST_CVV, today)?;
    let amount = Money::new(amount, Currency::UAH);
    match command {
        "direct" => direct(&client, order, amount).await,
        "sync" => sync(&client, order, amount).await,
        _ => Err(USAGE.into()),
    }
}

async fn direct(client: &Client, reference: &str, amount: Money) -> Result<(), Box<dyn Error>> {
    // region: direct
    // The buyer is on your page, so 3-D Secure may be asked for: give the address the
    // bank sends the buyer back to. `reference` is your order number, saved with the
    // order before sending: after a lost answer there is no invoice id, only this.
    let request =
        DirectPaymentRequest::new(amount, CardData::new(TEST_CARD, TEST_EXPIRY, TEST_CVV))
            .merchant_paym_info(MerchantPaymInfo::new().reference(reference))
            .initiation_kind(InitiationKind::Client)
            .redirect_url("https://shop.example/paid")
            // Your webhook receiver (its path has a secret segment): after a lost answer
            // the webhook still says how the payment ended.
            .webhook_url("https://shop.example/webhooks/monobank/acquiring/your-secret-segment");
    println!("paying order {reference}");
    // Sent once, never repeated by the program: a repeat could charge twice. After an
    // error that leaves the outcome open (`Error::Transport`, `Error::Decode`,
    // `Error::ResponseTooLarge`, a 5xx `Error::Api`), wait for the webhook and look for
    // `reference` in the statement: only a `success` row proves the payment, its
    // `cancel_list` says what went back, and a missing row proves nothing (`find_order`
    // in the `acquiring_wallet` example).
    let result = client.payment_direct(&request).await?;
    match (&result.status, &result.tds_url) {
        // A settled payment needs no confirmation, whatever else the answer has.
        (PaymentStatus::Success, _) => println!("paid: invoice {}", result.invoice_id),
        (PaymentStatus::Failure, _) => println!("refused: invoice {}", result.invoice_id),
        (_, Some(url)) => println!(
            "invoice {}: send the buyer to {url} for 3-D Secure",
            result.invoice_id
        ),
        (status, None) => println!("invoice {}: {status}", result.invoice_id),
    }
    // endregion
    Ok(())
}

async fn sync(client: &Client, reference: &str, amount: Money) -> Result<(), Box<dyn Error>> {
    // region: sync
    // Your own 3-D Secure gives the ECI (`eciIndicator`) and, with it, the CAVV; for Visa
    // "07" means the payment was not authenticated.
    let card = SyncCardData::new(TEST_CARD, CardNumberType::Fpan, TEST_EXPIRY, "07").cvv(TEST_CVV);
    let request =
        SyncPaymentRequest::new(amount, SyncPaymentSource::Card(card)).reference(reference);
    println!("paying order {reference}");
    // Answers with the invoice at once.
    // Sent once, never repeated by the program: a repeat could charge twice. After an
    // error that leaves the outcome open (`Error::Transport`, `Error::Decode`,
    // `Error::ResponseTooLarge`, a 5xx `Error::Api`), look for `reference` in the
    // statement, and again later: only a `success` row proves the payment, its
    // `cancel_list` says what went back, and a missing row proves nothing (`find_order`
    // in the `acquiring_wallet` example). This request takes no webhook address, so no
    // webhook will say it.
    let invoice = client.sync_payment(&request).await?;
    println!("invoice {}: {}", invoice.invoice_id, invoice.status);
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> Date {
        text.parse().unwrap()
    }

    #[test]
    fn a_number_passes_with_the_luhn_check_and_13_to_19_digits() {
        let today = date("2026-12-24");
        assert_eq!(check_card(TEST_CARD, "1230", "123", today), Ok(()));
        // The Visa test number of the payment networks; and 13 and 19 digits.
        assert_eq!(check_card("4111111111111111", "1230", "123", today), Ok(()));
        assert_eq!(check_card("4222222222222", "1230", "123", today), Ok(()));
        assert_eq!(
            check_card("6304000000000000000", "1230", "123", today),
            Ok(())
        );
        // One digit off fails the check.
        assert!(check_card("4444444444444449", "1230", "123", today).is_err());
        for wrong in [
            "",
            // 12 and 20 digits that pass the Luhn check: only the length is wrong.
            "444444444442",
            "44444444444444444444",
            "4444 4444 4444 4448",
            "444444444444444a",
            "4444444444444448x",
        ] {
            assert!(
                check_card(wrong, "1230", "123", today).is_err(),
                "{wrong:?}"
            );
        }
    }

    #[test]
    fn a_card_is_valid_to_the_end_of_its_month() {
        assert_eq!(
            check_card(TEST_CARD, "1226", "123", date("2026-12-31")),
            Ok(())
        );
        assert!(check_card(TEST_CARD, "1126", "123", date("2026-12-01")).is_err());
        assert_eq!(
            check_card(TEST_CARD, "0127", "123", date("2026-12-24")),
            Ok(())
        );
        for wrong in [
            "", "1", "130", "0026", "1326", "12/26", "12266", "ab26", "+130", "1+30", "12-1",
        ] {
            assert!(
                check_card(TEST_CARD, wrong, "123", date("2026-12-24")).is_err(),
                "{wrong:?}"
            );
        }
    }

    #[test]
    fn a_cvv_is_3_digits_and_4_only_for_american_express() {
        let today = date("2026-12-24");
        // The American Express test number of the payment networks (34 or 37).
        const AMEX: &str = "378282246310005";
        assert_eq!(check_card(TEST_CARD, "1230", "000", today), Ok(()));
        assert_eq!(check_card(AMEX, "1230", "1234", today), Ok(()));
        assert_eq!(check_card(AMEX, "1230", "123", today), Ok(()));
        for wrong in ["", "12", "1234", "12a", "+12", " 123", "12345"] {
            assert!(
                check_card(TEST_CARD, "1230", wrong, today).is_err(),
                "{wrong:?}"
            );
        }
        for wrong in ["12", "12345", "12a4"] {
            assert!(check_card(AMEX, "1230", wrong, today).is_err(), "{wrong:?}");
        }
    }
}

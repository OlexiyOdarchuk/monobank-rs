//! Test mode: what a client declares about its token, and the calls it then refuses.

use std::fmt;

use monobank_core::{InvalidRequest, Result};

use crate::client::Client;
use crate::order::MerchantPaymInfo;

/// The testing guide the refusals link to. It is the English page, because the messages
/// are English.
const GUIDE: &str = "https://monobank.ishawyha.dev/rust/en/guides/acquiring/testing/";

/// What kind of token a [`Client`] is used with, as declared with
/// [`ClientBuilder::mode`](crate::ClientBuilder::mode).
///
/// monobank tells a test payment from a real one by the token alone: the host, the paths
/// and the requests are the same. So nothing on the wire changes with the mode, and the
/// SDK cannot check the declaration (nothing in the API marks a test merchant, and the
/// SDK does not guess from the length of the token). The mode is something you declare;
/// the client keeps it visible (in its `Debug` output and in the `mode` field of the
/// `monobank.acquiring` tracing span of each call) and acts on it:
///
/// - [`Test`](Self::Test): the client refuses, before sending, the calls that are
///   known to go wrong on a test token. [Test mode](#test-mode) below lists them.
/// - [`Production`](Self::Production): the client refuses nothing. It cannot see a
///   test token; a test token declared `Production` makes invoices that take no money,
///   and a production token declared `Test` still moves real money.
///
/// # Test mode
///
/// A test token is the one issued at <https://api.monobank.ua/>, which is also the token
/// of the personal API. A client built with `.mode(Mode::Test)` refuses with
/// [`Error::InvalidRequest`](crate::Error::InvalidRequest), and sends nothing:
///
/// - [`split_receivers`](Client::split_receivers) and
///   [`split_receiver`](Client::split_receiver), and
///   [`create_invoice`](Client::create_invoice),
///   [`payment_direct`](Client::payment_direct) and
///   [`wallet_payment`](Client::wallet_payment) when a line of the basket has a
///   [`split_receiver`](crate::order::BasketItem::split_receiver). Several developers
///   in monobank's developer chat reported that split mode cannot be switched off on a
///   test token: after one split invoice, or one call of `split-receiver/list`, every
///   later invoice needs `basketOrder`, and a new test token does not reset it. The
///   bank does not document this. The opt-out is
///   [`allow_split_on_test_token`](crate::ClientBuilder::allow_split_on_test_token), for
///   a token you can spare.
///   ([`sync_payment`](Client::sync_payment) is not on the list: its request has no
///   basket, so it cannot name a split receiver.)
/// - [`receipt`](Client::receipt) and [`send_receipt`](Client::send_receipt): monobank's
///   docs say the endpoint does not work with a test token. There is no opt-out; if the
///   bank changes this, the refusal is removed.
///
/// The error says what was refused and why, how to test it anyway, and links the
/// matching section of the testing guide. Its text is not part of the API: match on the
/// error variant, not on the message.
///
/// ```
/// use monobank_acquiring::{Client, Mode};
///
/// # fn run() -> monobank_acquiring::Result<()> {
/// let client = Client::builder("test token").mode(Mode::Test).build()?;
/// assert_eq!(client.mode(), Mode::Test);
/// assert_eq!(client.mode().to_string(), "test");
/// # Ok(())
/// # }
/// # run().unwrap();
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Mode {
    /// A token from the business cabinet (<https://web.monobank.ua/>). The default; the
    /// client refuses nothing.
    #[default]
    Production,
    /// A test token from <https://api.monobank.ua/>; payments made with it take no money.
    /// The client refuses the calls listed at [`Mode`].
    Test,
}

impl fmt::Display for Mode {
    /// `production` or `test`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Production => "production",
            Self::Test => "test",
        })
    }
}

/// What a refusal says, apart from the call it refused.
struct Refusal {
    /// Why the bank's behaviour makes the call a bad idea.
    why: &'static str,
    /// How to test the thing anyway.
    how: &'static str,
    /// The section of the testing guide, with its `#`.
    section: &'static str,
}

const SPLIT: Refusal = Refusal {
    why: "split mode cannot be switched off on a test token, and every later invoice would need basketOrder",
    how: "use a test token you can spare with .mode(Mode::Test).allow_split_on_test_token(), or test without the bank with monobank-testkit",
    section: "#split-payments",
};

const RECEIPT: Refusal = Refusal {
    why: "monobank does not support invoice/receipt with a test token",
    how: "mock the call with monobank-testkit, or pay a small invoice with a production token and refund it (live test, refund opt-in)",
    section: "#receipts",
};

/// The error of a refused call: two lines, what and why, then how to test it. It names
/// the SDK's own method, never the token, an id or a part of the request.
fn refuse(method: &'static str, refusal: &Refusal) -> monobank_core::Error {
    InvalidRequest::new(format!(
        "{method} refused on a test token: {why}\nTo test this: {how}; see {GUIDE}{section}",
        why = refusal.why,
        how = refusal.how,
        section = refusal.section,
    ))
    .into()
}

impl Client {
    /// Refuses `method`, a call that uses split payments, on a client that is not
    /// production (so a mode added later is guarded until it says otherwise) and did not
    /// opt out with
    /// [`allow_split_on_test_token`](crate::ClientBuilder::allow_split_on_test_token).
    pub(crate) fn guard_split(&self, method: &'static str) -> Result<()> {
        if !matches!(self.mode(), Mode::Production) && !self.splits_allowed() {
            Err(refuse(method, &SPLIT))
        } else {
            Ok(())
        }
    }

    /// As [`guard_split`](Self::guard_split), for a call that uses split payments only
    /// when a line of the basket names a receiver. A blank id counts: it is sent.
    pub(crate) fn guard_split_lines(
        &self,
        method: &'static str,
        info: Option<&MerchantPaymInfo>,
    ) -> Result<()> {
        let splits = info.is_some_and(|info| {
            info.basket_order
                .iter()
                .any(|line| line.split_receiver_id.is_some())
        });
        if splits {
            self.guard_split(method)
        } else {
            Ok(())
        }
    }

    /// Refuses `method`, a receipt call, on a client that is not production. No opt-out.
    pub(crate) fn guard_receipt(&self, method: &'static str) -> Result<()> {
        if !matches!(self.mode(), Mode::Production) {
            Err(refuse(method, &RECEIPT))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_default() {
        assert_eq!(Mode::Production.to_string(), "production");
        assert_eq!(Mode::Test.to_string(), "test");
        assert_eq!(Mode::default(), Mode::Production);
    }
}

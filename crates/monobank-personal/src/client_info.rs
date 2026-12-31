//! What `GET /personal/client-info` returns: the client, their accounts and jars.

use core::fmt;

use monobank_types::{Currency, Money};
use serde::{Deserialize, Deserializer, Serialize};

use crate::prelude::*;
use crate::redact::{Ends, Initial, Redacted, UrlOrigin};

monobank_core::id_type! {
    #[no_debug]
    /// The id of a client (`clientId`). For the client of the token it is also the id of
    /// their page on `send.monobank.ua`, so it identifies the person: `Debug` hides it.
    pub struct ClientId;
}

impl fmt::Debug for ClientId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClientId(***)")
    }
}

monobank_core::id_type! {
    #[no_debug]
    /// The id of an account (`id` of an account): the `{account}` of
    /// [`Client::statement`](crate::Client::statement). `Debug` hides it.
    ///
    /// [`AccountId::DEFAULT`] (`"0"`) names the client's default account. A jar's
    /// statement is asked for with the jar's id: `AccountId::from(jar.id.clone())`.
    pub struct AccountId;
}

impl AccountId {
    /// `"0"`: the client's default account, as the spec allows in place of an id.
    pub const DEFAULT: &'static str = "0";

    /// The client's default account (`"0"`).
    #[must_use]
    pub fn default_account() -> Self {
        Self::new(Self::DEFAULT)
    }
}

impl fmt::Debug for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountId(***)")
    }
}

monobank_core::id_type! {
    #[no_debug]
    /// The id of one of the client's jars (`id` of a jar). It also works as the
    /// `{account}` of a statement (see [`AccountId`]). `Debug` hides it.
    pub struct JarId;
}

impl fmt::Debug for JarId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JarId(***)")
    }
}

impl From<JarId> for AccountId {
    /// A jar's id in the place of an account id: the statement endpoint takes either.
    fn from(id: JarId) -> Self {
        Self(id.0)
    }
}

monobank_core::id_type! {
    #[no_debug]
    /// The id for `https://send.monobank.ua/{sendId}` (`sendId`): the page where others
    /// can pay into the account or jar. It leads to the person: `Debug` hides it.
    pub struct SendId;
}

impl fmt::Debug for SendId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SendId(***)")
    }
}

monobank_core::id_type! {
    #[no_debug]
    /// An IBAN as the bank writes it (`iban`, `counterIban`): personal data. `Debug`
    /// shows the country and the last 4 characters.
    pub struct Iban;
}

impl fmt::Debug for Iban {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let masked = Ends {
            value: self.as_str(),
            head: 2,
        };
        write!(f, "Iban({masked:?})")
    }
}

monobank_core::id_type! {
    #[no_debug]
    /// A masked card number (`maskedPan`), such as `537541******1234`. `Debug` shows
    /// only the last 4 digits.
    pub struct MaskedPan;
}

impl fmt::Debug for MaskedPan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let masked = Ends {
            value: self.as_str(),
            head: 0,
        };
        write!(f, "MaskedPan({masked:?})")
    }
}

monobank_core::id_type! {
    #[no_debug]
    /// A taxpayer number (`tin`, РНОКПП): personal data. `Debug` hides it.
    pub struct Tin;
}

impl fmt::Debug for Tin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Tin(***)")
    }
}

monobank_core::string_enum! {
    /// The kind of an account (`type`).
    pub enum AccountType {
        /// A black card.
        Black = "black",
        /// A white card.
        White = "white",
        /// A platinum card.
        Platinum = "platinum",
        /// An iron card.
        Iron = "iron",
        /// An account of a sole proprietor (ФОП).
        Fop = "fop",
        /// A yellow card (for children).
        Yellow = "yellow",
        /// An account for state aid (єПідтримка).
        EAid = "eAid",
        /// A `rebuilding` account. Only the corporate spec `v261113` lists it, without
        /// saying what product it is.
        Rebuilding = "rebuilding",
        /// An `atb` account. Only the corporate spec `v261113` lists it, without saying
        /// what product it is.
        Atb = "atb",
        /// A `madeInUkraine` account. Only the corporate spec `v261113` lists it,
        /// without saying what product it is.
        MadeInUkraine = "madeInUkraine",
        /// A Diia card (Дія.Картка). Only the corporate spec `v261113` lists it; the
        /// personal spec `v261218` does not.
        Diia = "diia",
    }
}

monobank_core::string_enum! {
    /// What an account's cashback is paid in (`cashbackType`).
    pub enum CashbackType {
        /// No cashback.
        None = "None",
        /// Hryvnias.
        Uah = "UAH",
        /// Miles.
        Miles = "Miles",
    }
}

/// The client of the token, their accounts and jars, as [`Client::client_info`]
/// returns it.
///
/// `Debug` hides permissions and shows only counts of accounts, jars and managed
/// clients. `Serialize` writes the SDK's JSON form (the bank's names), which
/// `Deserialize` reads back.
///
/// [`Client::client_info`]: crate::Client::client_info
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ClientInfo {
    /// The client's id (`clientId`).
    pub client_id: ClientId,
    /// The client's name (`name`): personal data. Empty if the answer has none.
    #[serde(default, deserialize_with = "crate::wire::readable_or_default")]
    pub name: String,
    /// Where the bank sends the events of the client's accounts (`webHookUrl`), if a
    /// webhook is set. Set it with [`Client::set_webhook`](crate::Client::set_webhook),
    /// turn it off with [`Client::delete_webhook`](crate::Client::delete_webhook).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub web_hook_url: Option<String>,
    /// What the token may do (`permissions`), one letter per permission, such as
    /// `"psfj"`. The spec does not list the letters.
    #[serde(default, deserialize_with = "crate::wire::readable_or_default")]
    pub permissions: String,
    /// Whether the client is 18 or older (`isAdult`). Absent without grant `A`, which
    /// does not mean the client is a minor. `false` means under 18 or a date of birth
    /// the bank does not know (corporate spec v261113).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub is_adult: Option<bool>,
    /// The client's accounts (`accounts`).
    #[serde(default, deserialize_with = "crate::wire::null_as_default")]
    pub accounts: Vec<Account>,
    /// The client's jars (`jars`).
    #[serde(default, deserialize_with = "crate::wire::null_as_default")]
    pub jars: Vec<Jar>,
    /// Clients who gave this one, as their accountant, access to their sole
    /// proprietor accounts (`managedClients`).
    #[serde(
        default,
        deserialize_with = "crate::wire::null_as_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub managed_clients: Vec<ManagedClient>,
}

impl ClientInfo {
    /// The client's own account with this id (not a managed client's).
    #[must_use]
    pub fn account(&self, id: &AccountId) -> Option<&Account> {
        self.accounts.iter().find(|account| account.id == *id)
    }

    /// The client's own accounts in this currency, in the bank's order.
    pub fn accounts_by_currency(&self, currency: Currency) -> impl Iterator<Item = &Account> {
        self.accounts
            .iter()
            .filter(move |account| account.currency_code == Some(currency))
    }

    /// The client's own account with this IBAN, as the bank writes it (capital letters,
    /// no spaces).
    #[must_use]
    pub fn account_by_iban(&self, iban: impl AsRef<str>) -> Option<&Account> {
        let iban = iban.as_ref();
        self.accounts
            .iter()
            .find(|account| account.iban.as_ref().is_some_and(|i| i.as_str() == iban))
    }

    /// The client's jar with this id.
    #[must_use]
    pub fn jar(&self, id: &JarId) -> Option<&Jar> {
        self.jars.iter().find(|jar| jar.id == *id)
    }
}

impl fmt::Debug for ClientInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientInfo")
            .field("client_id", &self.client_id)
            .field("name", &Initial(&self.name))
            .field("web_hook_url", &self.web_hook_url.as_deref().map(UrlOrigin))
            .field("permissions", &Redacted)
            .field("is_adult", &Redacted)
            .field("accounts", &self.accounts.len())
            .field("jars", &self.jars.len())
            .field("managed_clients", &self.managed_clients.len())
            .finish()
    }
}

/// An account of the client (an item of `accounts`), or of a managed client.
///
/// Amounts are in minor units of [`currency_code`](Self::currency_code); the methods of
/// the same names give them as [`Money`]. Only the id is certain to be there: a field that
/// the answer leaves out, or that cannot be read, is `None`, which is not zero.
///
/// `Debug` masks the id, the IBAN and the card
/// numbers and hides the credit limit and cashback type. `Serialize` writes the SDK's JSON form.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Account {
    /// The account's id (`id`).
    pub id: AccountId,
    /// The id of the account's payment page (`sendId`); missing for the accounts of
    /// managed clients.
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub send_id: Option<SendId>,
    /// The balance in minor units (`balance`); see [`balance()`](Self::balance).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub balance: Option<i64>,
    /// The credit limit in minor units (`creditLimit`); see
    /// [`credit_limit()`](Self::credit_limit).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub credit_limit: Option<i64>,
    /// The kind of account (`type`).
    #[serde(
        rename = "type",
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub account_type: Option<AccountType>,
    /// The currency of the account (`currencyCode`).
    /// `None` if the answer has none or sends what is no code, such as 0.
    #[serde(
        default,
        deserialize_with = "monobank_core::serde_helpers::readable_or_noted",
        skip_serializing_if = "Option::is_none"
    )]
    pub currency_code: Option<Currency>,
    /// What cashback is paid in (`cashbackType`); missing for the accounts of managed
    /// clients.
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub cashback_type: Option<CashbackType>,
    /// The masked numbers of the account's cards (`maskedPan`); premium accounts can
    /// have more than one.
    #[serde(
        default,
        deserialize_with = "crate::wire::readable_items",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub masked_pan: Vec<MaskedPan>,
    /// The account's IBAN (`iban`).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub iban: Option<Iban>,
}

impl Account {
    /// The balance as [`Money`]; `None` if the answer has no balance or no currency.
    #[must_use]
    pub fn balance(&self) -> Option<Money> {
        Some(Money::new(self.balance?, self.currency_code?))
    }

    /// The credit limit as [`Money`]; `None` if the answer has no limit or no currency.
    #[must_use]
    pub fn credit_limit(&self) -> Option<Money> {
        Some(Money::new(self.credit_limit?, self.currency_code?))
    }
}

impl fmt::Debug for Account {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Account")
            .field("id", &self.id)
            .field("send_id", &self.send_id)
            .field("balance", &self.balance)
            .field("credit_limit", &self.credit_limit.map(|_| Redacted))
            .field("account_type", &self.account_type)
            .field("currency_code", &self.currency_code)
            .field(
                "cashback_type",
                &self.cashback_type.as_ref().map(|_| Redacted),
            )
            .field("masked_pan", &self.masked_pan)
            .field("iban", &self.iban)
            .finish()
    }
}

/// One of the client's jars (an item of `jars`).
///
/// Not the same as [`jar::Jar`](crate::jar::Jar), which is anyone's jar read without a
/// token. Only the id is certain to be there, as in an [`Account`]. Amounts are in minor units of [`currency_code`](Self::currency_code); the
/// methods of the same names give them as [`Money`]. `Debug` masks the id and hides
/// the title and the description (the owner's own text).
/// `Serialize` writes the SDK's JSON form.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Jar {
    /// The jar's id (`id`).
    pub id: JarId,
    /// The id of the jar's payment page (`sendId`).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub send_id: Option<SendId>,
    /// The name of the jar (`title`).
    #[serde(default, deserialize_with = "crate::wire::readable_or_default")]
    pub title: String,
    /// The owner's text (`description`).
    #[serde(default, deserialize_with = "crate::wire::readable_or_default")]
    pub description: String,
    /// The currency of the jar (`currencyCode`).
    #[serde(
        default,
        deserialize_with = "monobank_core::serde_helpers::readable_or_noted",
        skip_serializing_if = "Option::is_none"
    )]
    pub currency_code: Option<Currency>,
    /// The balance in minor units (`balance`); see [`balance()`](Self::balance).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub balance: Option<i64>,
    /// The goal in minor units (`goal`), if the jar has one; see
    /// [`goal()`](Self::goal).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub goal: Option<i64>,
}

impl Jar {
    /// The balance as [`Money`]; `None` if the answer has no balance or no currency.
    #[must_use]
    pub fn balance(&self) -> Option<Money> {
        Some(Money::new(self.balance?, self.currency_code?))
    }

    /// The goal as [`Money`]; `None` if the jar has none, or the answer no currency.
    #[must_use]
    pub fn goal(&self) -> Option<Money> {
        Some(Money::new(self.goal?, self.currency_code?))
    }
}

impl fmt::Debug for Jar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Jar")
            .field("id", &self.id)
            .field("send_id", &self.send_id)
            // The owner's own text, hidden as a statement row's description is.
            .field("title", &Redacted)
            .field("description", &Redacted)
            .field("currency_code", &self.currency_code)
            .field("balance", &self.balance)
            .field("goal", &self.goal)
            .finish()
    }
}

/// A client who gave this one access to their sole proprietor accounts as their
/// accountant (an item of `managedClients`).
///
/// The bank sends no events of these accounts to the webhook. `Debug` shows the
/// first letter of the name and how many accounts there are, and hides the id and the
/// taxpayer number. `Serialize` writes the SDK's JSON form.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct ManagedClient {
    /// The client's id (`clientId`).
    pub client_id: ClientId,
    /// The client's taxpayer number (`tin`): personal data. The spec types it as a
    /// string but its example is a number; both are read.
    #[serde(
        default,
        deserialize_with = "tin_from_string_or_number",
        skip_serializing_if = "Option::is_none"
    )]
    pub tin: Option<Tin>,
    /// The client's name (`name`): personal data.
    #[serde(default, deserialize_with = "crate::wire::readable_or_default")]
    pub name: String,
    /// The accounts this client opened to the accountant (`accounts`), with no
    /// `sendId`, `cashbackType` or `maskedPan`.
    #[serde(default, deserialize_with = "crate::wire::null_as_default")]
    pub accounts: Vec<Account>,
}

impl fmt::Debug for ManagedClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManagedClient")
            .field("client_id", &self.client_id)
            .field("tin", &self.tin)
            .field("name", &Initial(&self.name))
            .field("accounts", &self.accounts.len())
            .finish()
    }
}

/// `tin` as a string or a number (as in the spec's example); anything else is `None`.
fn tin_from_string_or_number<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Tin>, D::Error> {
    Ok(crate::wire::text_or_number(deserializer)?.map(Tin::new))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tin_reads_a_string_or_a_number() {
        let read = |json: &str| -> Option<Tin> {
            serde_json::from_str::<ManagedClient>(json).unwrap().tin
        };
        assert_eq!(
            read(r#"{"clientId":"c","tin":"0123456789"}"#),
            Some(Tin::new("0123456789"))
        );
        assert_eq!(
            read(r#"{"clientId":"c","tin":1234567890}"#),
            Some(Tin::new("1234567890"))
        );
        assert_eq!(read(r#"{"clientId":"c","tin":null}"#), None);
        assert_eq!(read(r#"{"clientId":"c"}"#), None);
        assert_eq!(read(r#"{"clientId":"c","tin":-1}"#), None);
    }

    #[test]
    fn managed_client_debug_shows_only_how_many_accounts() {
        let client: ManagedClient = serde_json::from_str(
            r#"{"clientId":"c-1","tin":1234567890,"name":"Мазепа Іван","accounts":[
            {"id":"a-1","balance":4200,"creditLimit":0,"type":"fop","currencyCode":980}]}"#,
        )
        .unwrap();
        assert_eq!(
            format!("{client:?}"),
            "ManagedClient { client_id: ClientId(***), tin: Some(Tin(***)), name: М***, \
             accounts: 1 }"
        );
    }

    #[test]
    fn unknown_account_type_and_cashback_decode() {
        let account: Account = serde_json::from_str(
            r#"{"id":"a","balance":1,"creditLimit":0,"type":"madeup","currencyCode":980,"cashbackType":"Stars"}"#,
        )
        .unwrap();
        assert_eq!(account.account_type.unwrap().as_str(), "madeup");
        assert_eq!(account.cashback_type.unwrap().as_str(), "Stars");
        assert_eq!(account.iban, None);
        assert!(account.masked_pan.is_empty());
    }

    /// Every value of `Account.type` in the corporate spec `v261113`, in its order.
    #[test]
    fn every_account_type_of_the_corporate_spec_has_a_variant() {
        let spec = [
            ("black", AccountType::Black),
            ("white", AccountType::White),
            ("platinum", AccountType::Platinum),
            ("iron", AccountType::Iron),
            ("yellow", AccountType::Yellow),
            ("fop", AccountType::Fop),
            ("eAid", AccountType::EAid),
            ("rebuilding", AccountType::Rebuilding),
            ("atb", AccountType::Atb),
            ("madeInUkraine", AccountType::MadeInUkraine),
            ("diia", AccountType::Diia),
        ];
        for (wire, variant) in spec {
            let account: Account = serde_json::from_str(&format!(
                r#"{{"id":"a","balance":1,"creditLimit":0,"type":"{wire}","currencyCode":980}}"#
            ))
            .unwrap();
            assert_eq!(account.account_type.as_ref(), Some(&variant), "{wire}");
            assert_eq!(variant.as_str(), wire);
            assert_eq!(AccountType::from(wire), variant);
        }
    }

    #[test]
    fn jar_converts_to_a_statement_account() {
        let id = AccountId::from(JarId::new("j1"));
        assert_eq!(id.as_str(), "j1");
        assert_eq!(AccountId::default_account().as_str(), "0");
    }
}

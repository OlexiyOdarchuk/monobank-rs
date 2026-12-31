//! What `GET /personal/client-info` returns to a company: the client, their accounts
//! and jars, as far as the access allows.

use core::fmt;

use monobank_personal::{
    AccountId, AccountType, CashbackType, ClientId, Iban, Jar, MaskedPan, SendId, Tin,
};
use monobank_types::{Currency, Money};
use serde::{Deserialize, Serialize};

use crate::permission::Permissions;
use crate::prelude::*;
use crate::redact::{Initial, Redacted, redact_opt};
use crate::wire::{
    filled, null_as_default, optional_tin, readable, readable_items, readable_or_default,
};

monobank_core::string_enum! {
    #[no_report_value]
    /// Kind of identity document returned by monoID.
    pub enum IdentityDocumentType {
        /// Passport booklet.
        Passport = "passport",
        /// International passport.
        ForeignPassport = "zpassport",
        /// ID card.
        IdPassport = "idpassport",
        /// Residence permit.
        ResidencePermit = "ident",
        /// No document found.
        Unspecified = "",
    }
}

monobank_core::string_enum! {
    #[no_report_value]
    /// Gender returned by monoID.
    pub enum Gender {
        /// Man.
        Man = "man",
        /// Woman.
        Woman = "woman",
        /// No value on file.
        Unspecified = "",
    }
}

/// Identity returned for permission `d` by [`mono_id`](crate::LinkClient::mono_id).
/// JSON serialization includes sensitive identity data. Debug output hides every field.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct MonoIdInfo {
    /// Included when the service key has payment permission `g`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<ClientId>,
    /// Place of birth (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub address_of_birth: Option<String>,
    /// Registered address (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub address_of_registration: Option<String>,
    /// Birth date as DD.MM.YYYY (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub birth_day: Option<String>,
    /// Kind of identity document (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub document_type: Option<IdentityDocumentType>,
    /// Email address (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub email: Option<String>,
    /// First name (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub f_name: Option<String>,
    /// Last name (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub l_name: Option<String>,
    /// Patronymic (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub m_name: Option<String>,
    /// Gender (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub gender: Option<Gender>,
    /// Tax identification number (monoID only). The spec types it as a string; a number
    /// is read too.
    #[serde(
        default,
        deserialize_with = "optional_tin",
        skip_serializing_if = "Option::is_none"
    )]
    pub inn: Option<Tin>,
    /// Document number (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub passport_number: Option<String>,
    /// Document series (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub passport_series: Option<String>,
    /// Phone number (monoID only).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub phone_number: Option<String>,
}

impl MonoIdInfo {
    /// Itself, or an error when no identity field has a value, which is what an access
    /// without permission `d` gives. `clientId` does not count: other accesses have it.
    pub(crate) fn with_identity(self) -> monobank_core::Result<Self> {
        let fields = [
            self.address_of_birth.as_deref(),
            self.address_of_registration.as_deref(),
            self.birth_day.as_deref(),
            self.document_type
                .as_ref()
                .map(IdentityDocumentType::as_str),
            self.email.as_deref(),
            self.f_name.as_deref(),
            self.l_name.as_deref(),
            self.m_name.as_deref(),
            self.gender.as_ref().map(Gender::as_str),
            self.inn.as_ref().map(Tin::as_str),
            self.passport_number.as_deref(),
            self.passport_series.as_deref(),
            self.phone_number.as_deref(),
        ];
        if fields.iter().flatten().any(|text| !text.trim().is_empty()) {
            Ok(self)
        } else {
            Err(monobank_core::Error::MissingData(
                "the grant has no monoID permission (`d`) and carries no identity data",
            ))
        }
    }
}

impl fmt::Debug for MonoIdInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonoIdInfo").finish_non_exhaustive()
    }
}

/// The client of an access, as [`Client::client_info`](crate::LinkClient::client_info)
/// returns it (`UserInfo`).
///
/// Not the personal API's `ClientInfo`: here what is present depends on the
/// permissions the client gave, so balances, the client's id and the adult flag are
/// optional. The ids, the jars and the statement rows are `monobank-personal`'s.
///
/// `Debug` is the personal `ClientInfo`'s: the first letter of the name and how many
/// accounts, jars and managed clients there are; it hides the id, the permissions and
/// [`is_adult`](Self::is_adult). `Serialize` writes the SDK's JSON form (the bank's names).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "UserInfo")]
pub struct ClientInfo {
    /// The client's id (`clientId`), also their id on `send.monobank.ua`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<ClientId>,
    /// The client's name (`name`): last and first name with [`Permission::Name`],
    /// a shortened name without it. Personal data.
    ///
    /// [`Permission::Name`]: crate::Permission::Name
    #[serde(default, deserialize_with = "readable_or_default")]
    pub name: String,
    /// The permissions the client gave (`permissions`). `None` when the answer does not
    /// say, which is not the same as giving none; the rest of the answer is read all
    /// the same. The spec does not describe the answer to an access with permission
    /// `c` ([`Permission::Checkbox`](crate::Permission::Checkbox)): it has another
    /// format, so do not count on any field of this type there.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub permissions: Option<Permissions>,
    /// Whether the client is 18 or older (`isAdult`): only with
    /// [`Permission::IsAdult`](crate::Permission::IsAdult). `None` says nothing about
    /// the age; `Some(false)` means under 18 or the birth date is unknown.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub is_adult: Option<bool>,
    /// The client's accounts (`accounts`; with `s`, `f`, `S` or `F`). Only open ones.
    #[serde(default, deserialize_with = "null_as_default")]
    pub accounts: Vec<Account>,
    /// The client's jars (`jars`; with `j`, only those of the request's `sendIds`).
    #[serde(default, deserialize_with = "null_as_default")]
    pub jars: Vec<Jar>,
    /// The clients whose sole proprietor accounts this client keeps as an accountant
    /// (`managedClients`; with `m`).
    #[serde(
        default,
        deserialize_with = "null_as_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub managed_clients: Vec<ManagedClient>,
}

impl ClientInfo {
    /// The account with this id.
    #[must_use]
    pub fn account(&self, id: &AccountId) -> Option<&Account> {
        self.accounts.iter().find(|account| account.id == *id)
    }
}

impl fmt::Debug for ClientInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientInfo")
            .field("client_id", &self.client_id)
            .field("name", &Initial(&self.name))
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
/// [`balance`](Self::balance) and [`credit_limit`](Self::credit_limit) come only with
/// [`Permission::PersonalAccounts`](crate::Permission::PersonalAccounts) or
/// [`Permission::SoleProprietorAccounts`](crate::Permission::SoleProprietorAccounts);
/// with the list permissions (`S`, `F`) they are `None`, not 0. Only the id and the currency
/// are certain to be there: another field that the answer leaves out, or that cannot be read,
/// is `None`. `Debug` masks the id, the IBAN and the card numbers and hides the credit limit
/// and cashback type.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Account {
    /// The account's id (`id`): the `{account}` of a statement.
    pub id: AccountId,
    /// The id of the account's payment page (`sendId`); `None` when topping it up is
    /// not available.
    #[serde(
        default,
        deserialize_with = "filled",
        skip_serializing_if = "Option::is_none"
    )]
    pub send_id: Option<SendId>,
    /// The balance in minor units (`balance`), if the access shows it.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub balance: Option<i64>,
    /// The credit limit in minor units (`creditLimit`), if the access shows it.
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub credit_limit: Option<i64>,
    /// The kind of account (`type`).
    #[serde(
        rename = "type",
        default,
        deserialize_with = "readable",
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
    /// What cashback is paid in (`cashbackType`; personal accounts with `s`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub cashback_type: Option<CashbackType>,
    /// The masked numbers of the account's cards (`maskedPan`; empty for sole
    /// proprietor accounts).
    #[serde(
        default,
        deserialize_with = "readable_items",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub masked_pan: Vec<MaskedPan>,
    /// The account's IBAN (`iban`).
    #[serde(
        default,
        deserialize_with = "readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub iban: Option<Iban>,
}

impl Account {
    /// The balance as [`Money`], if the access shows it and the currency is there.
    #[must_use]
    pub fn balance(&self) -> Option<Money> {
        Some(Money::new(self.balance?, self.currency_code?))
    }

    /// The credit limit as [`Money`], if the access shows it and the currency is there.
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
            .field("credit_limit", &redact_opt(self.credit_limit.as_ref()))
            .field("account_type", &self.account_type)
            .field("currency_code", &self.currency_code)
            .field("cashback_type", &redact_opt(self.cashback_type.as_ref()))
            .field("masked_pan", &self.masked_pan)
            .field("iban", &self.iban)
            .finish()
    }
}

/// A client whose sole proprietor accounts this client keeps as an accountant (an item
/// of `managedClients`). `Debug` shows the first letter of the name and how many accounts
/// there are, and hides the id and the taxpayer number.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "ManagedClientInfo")]
pub struct ManagedClient {
    /// The client's id (`clientId`).
    pub client_id: ClientId,
    /// The client's taxpayer number (`tin`, РНОКПП). The spec types it as a string;
    /// a number is read too, as the personal API's spec example has one.
    #[serde(
        default,
        deserialize_with = "optional_tin",
        skip_serializing_if = "Option::is_none"
    )]
    pub tin: Option<Tin>,
    /// The client's name (`name`).
    #[serde(default, deserialize_with = "readable_or_default")]
    pub name: String,
    /// Their sole proprietor accounts (`accounts`).
    #[serde(default, deserialize_with = "null_as_default")]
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::Permission;

    /// The spec's `UserInfo` example, with its `Account`, `JarInfo` and
    /// `ManagedClientInfo` examples (`specs/corporate.json`, `v261113`).
    pub(crate) const SPEC_EXAMPLE: &str = r#"{
        "accounts": [{"balance": 10000000, "cashbackType": "UAH", "creditLimit": 10000000,
            "currencyCode": 980, "iban": "UA733220010000026201234567890",
            "id": "kKGVoZuHWzqVoZuH", "maskedPan": ["537541******1234"],
            "sendId": "uHWzqVoZuH", "type": "black"}],
        "clientId": "3MSaMMtczs",
        "isAdult": true,
        "jars": [{"balance": 1000000, "currencyCode": 980, "description": "Щоб скоріше перемогти",
            "goal": 10000000, "id": "kKGVoZuHWzqVoZuH", "sendId": "jar/9FbwRMoYJt",
            "title": "На тепловізор"}],
        "managedClients": [{"accounts": [{"balance": 10000000, "creditLimit": 0,
            "currencyCode": 980, "iban": "UA733220010000026201234567890",
            "id": "kKGVoZuHWzqVoZuH", "maskedPan": ["537541******1234"], "type": "fop"}],
            "clientId": "3MSaMMtczs", "name": "Мазепа Іван", "tin": "1234567890"}],
        "name": "Мазепа Іван",
        "permissions": "psf",
        "webHookUrl": ""
    }"#;

    #[test]
    fn decodes_the_spec_example() {
        let info: ClientInfo = serde_json::from_str(SPEC_EXAMPLE).unwrap();
        assert_eq!(info.client_id, Some(ClientId::new("3MSaMMtczs")));
        assert_eq!(info.is_adult, Some(true));
        assert!(
            info.permissions
                .as_ref()
                .is_some_and(|given| given.contains(Permission::SoleProprietorAccounts))
        );
        let account = info.account(&AccountId::new("kKGVoZuHWzqVoZuH")).unwrap();
        assert_eq!(
            account.balance(),
            Some(Money::new(10_000_000, Currency::UAH))
        );
        assert_eq!(account.send_id, Some(SendId::new("uHWzqVoZuH")));
        assert_eq!(info.jars.len(), 1);
        assert_eq!(info.managed_clients[0].accounts[0].credit_limit, Some(0));
        let debug = format!("{info:?}");
        for hidden in [
            "Мазепа",
            "UA733220010000026201234567890",
            "1234567890",
            "537541",
        ] {
            assert!(!debug.contains(hidden), "{hidden}: {debug}");
        }
    }

    /// The same masks as `monobank-personal`'s types of the same names.
    #[test]
    fn client_info_debug_masks_personal_data() {
        let info: ClientInfo = serde_json::from_str(SPEC_EXAMPLE).unwrap();
        let debug = format!("{info:?}");
        assert_eq!(
            debug,
            "ClientInfo { client_id: Some(ClientId(***)), name: М***, permissions: ***, \
             is_adult: ***, accounts: 1, jars: 1, managed_clients: 1 }"
        );
        let pretty = format!("{info:#?}");
        for hidden in ["Account {", "Jar {", "ManagedClient {", "Мазепа", "psf"] {
            assert!(!pretty.contains(hidden), "{hidden} in {pretty}");
        }
    }

    #[test]
    fn account_debug_masks_personal_data() {
        let mut info: ClientInfo = serde_json::from_str(SPEC_EXAMPLE).unwrap();
        // The spec example gives balance and credit limit the same value.
        info.accounts[0].credit_limit = Some(87_654_321);
        info.accounts[0].cashback_type = Some(CashbackType::Miles);
        let account = &info.accounts[0];
        let debug = format!("{account:?} {account:#?}");
        for hidden in [
            "87654321",
            "Miles",
            "kKGVoZuHWzqVoZuH",
            "uHWzqVoZuH",
            "UA733220010000026201234567890",
            "537541",
        ] {
            assert!(!debug.contains(hidden), "{hidden} in {debug}");
        }
        for shown in [
            "balance: Some(10000000)",
            "credit_limit: Some(***)",
            "cashback_type: Some(***)",
            "Iban(UA***7890)",
            "MaskedPan(***1234)",
        ] {
            assert!(debug.contains(shown), "{shown} not in {debug}");
        }
        // Whether the access shows them stays visible: `None` is not a value.
        info.accounts[0].credit_limit = None;
        info.accounts[0].cashback_type = None;
        let debug = format!("{:?}", info.accounts[0]);
        assert!(debug.contains("credit_limit: None"), "{debug}");
        assert!(debug.contains("cashback_type: None"), "{debug}");
    }

    #[test]
    fn managed_client_debug_shows_only_how_many_accounts() {
        let info: ClientInfo = serde_json::from_str(SPEC_EXAMPLE).unwrap();
        assert_eq!(
            format!("{:?}", info.managed_clients[0]),
            "ManagedClient { client_id: ClientId(***), tin: Some(Tin(***)), name: М***, \
             accounts: 1 }"
        );
    }

    /// The spec types `tin` as a string; the personal API's same endpoint has been
    /// seen with a number (its spec example), so both are read.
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

    /// The spec's `Account.type` enum (`v261113`) has eleven values; the four newest
    /// were `Unknown` before.
    #[test]
    fn an_account_of_each_type_of_the_spec_decodes() {
        let spec = [
            "black",
            "white",
            "platinum",
            "iron",
            "yellow",
            "fop",
            "eAid",
            "rebuilding",
            "atb",
            "madeInUkraine",
            "diia",
        ];
        for wire in spec {
            let json =
                SPEC_EXAMPLE.replacen(r#""type": "black""#, &format!(r#""type": "{wire}""#), 1);
            let info: ClientInfo = serde_json::from_str(&json).unwrap();
            let kind = info.accounts[0].account_type.as_ref().unwrap();
            assert_eq!(kind.as_str(), wire);
            assert!(!matches!(kind, AccountType::Unknown(_)), "{wire}");
        }
    }

    #[test]
    fn list_permissions_give_no_balance_not_zero() {
        // With `S` or `F` only (go-audit C10: go-monobank-sdk shows 0).
        let info: ClientInfo = serde_json::from_str(
            r#"{"permissions":"S","webHookUrl":"","accounts":[{"currencyCode":980,
            "iban":"UA733220010000026201234567890","id":"a","maskedPan":[],"sendId":"",
            "type":"white"}]}"#,
        )
        .unwrap();
        let account = &info.accounts[0];
        assert_eq!(account.balance(), None);
        assert_eq!(account.credit_limit(), None);
        assert_eq!(account.send_id, None);
        assert_eq!(info.client_id, None);
        assert_eq!(info.is_adult, None);
    }
}

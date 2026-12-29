//! What a company may read of a client: one letter per permission.

use core::fmt;

use crate::prelude::*;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// One permission, a letter on the wire (`X-Permissions`, `permission`,
/// `permissions`).
///
/// The letters and their meaning are the spec's (`v261113`, "Права (permissions)").
/// A letter this version does not know is [`Other`](Self::Other); build values with
/// [`from_letter`](Self::from_letter), so `'s'` becomes
/// [`PersonalAccounts`](Self::PersonalAccounts) and not `Other('s')`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Permission {
    /// `p`: the client's last and first name ([`ClientInfo::name`](crate::ClientInfo::name);
    /// without it the bank gives a shortened name).
    Name,
    /// `s`: personal accounts with their balance, and their statements.
    PersonalAccounts,
    /// `f`: sole proprietor (ФОП) accounts with their balance, and their statements.
    SoleProprietorAccounts,
    /// `S`: the list of personal accounts (IBANs), without balance or statement.
    PersonalAccountList,
    /// `F`: the list of sole proprietor accounts (IBANs), without balance or statement.
    SoleProprietorAccountList,
    /// `j`: the client's jars and their statements; only the jars whose `sendId` the
    /// client gave you ([`AccessRequest::send_ids`](crate::AccessRequest::send_ids)).
    Jars,
    /// `A`: whether the client is an adult ([`ClientInfo::is_adult`](crate::ClientInfo::is_adult)).
    IsAdult,
    /// `d`: identification of the client (monoID). Given only after a separate review,
    /// usually to state bodies; its answer has another format, not described by the
    /// spec.
    Identification,
    /// `m`: the clients whose sole proprietor accounts this client keeps as an
    /// accountant ([`ClientInfo::managed_clients`](crate::ClientInfo::managed_clients)).
    ManagedClients,
    /// `c`: Checkbox; its answer has another format, not described by the spec.
    Checkbox,
    /// A letter this version does not know (the spec also mentions `i`, which cannot
    /// be combined with others, without saying what it gives).
    Other(char),
}

impl Permission {
    /// The permission of a letter.
    #[must_use]
    pub fn from_letter(letter: char) -> Self {
        match letter {
            'p' => Self::Name,
            's' => Self::PersonalAccounts,
            'f' => Self::SoleProprietorAccounts,
            'S' => Self::PersonalAccountList,
            'F' => Self::SoleProprietorAccountList,
            'j' => Self::Jars,
            'A' => Self::IsAdult,
            'd' => Self::Identification,
            'm' => Self::ManagedClients,
            'c' => Self::Checkbox,
            other => Self::Other(other),
        }
    }

    /// The letter on the wire.
    #[must_use]
    pub fn letter(self) -> char {
        match self {
            Self::Name => 'p',
            Self::PersonalAccounts => 's',
            Self::SoleProprietorAccounts => 'f',
            Self::PersonalAccountList => 'S',
            Self::SoleProprietorAccountList => 'F',
            Self::Jars => 'j',
            Self::IsAdult => 'A',
            Self::Identification => 'd',
            Self::ManagedClients => 'm',
            Self::Checkbox => 'c',
            Self::Other(letter) => letter,
        }
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.letter())
    }
}

/// A set of permissions, written as their letters (`"psf"`), each at most once, in the
/// order added.
///
/// ```
/// use monobank_corporate::{Permission, Permissions};
///
/// let wanted = Permissions::new()
///     .with(Permission::Name)
///     .with(Permission::PersonalAccounts);
/// assert_eq!(wanted.to_string(), "ps");
/// assert!(Permissions::from_letters("psf").contains(Permission::SoleProprietorAccounts));
/// ```
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct Permissions(Vec<Permission>);

impl Permissions {
    /// No permissions.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The permissions of `letters` (`"psf"`); a repeated letter counts once.
    #[must_use]
    pub fn from_letters(letters: &str) -> Self {
        letters.chars().map(Permission::from_letter).collect()
    }

    /// Adds `permission` (once).
    #[must_use]
    pub fn with(mut self, permission: Permission) -> Self {
        self.insert(permission);
        self
    }

    /// Adds `permission`; `false` if it was there already. `Other('s')` is taken as
    /// [`Permission::PersonalAccounts`], so no letter can be sent twice.
    pub fn insert(&mut self, permission: Permission) -> bool {
        let permission = Permission::from_letter(permission.letter());
        if self.contains(permission) {
            return false;
        }
        self.0.push(permission);
        true
    }

    /// Whether `permission` (or its letter) is in the set.
    #[must_use]
    pub fn contains(&self, permission: Permission) -> bool {
        self.0
            .contains(&Permission::from_letter(permission.letter()))
    }

    /// The permissions, in the order added.
    pub fn iter(&self) -> impl Iterator<Item = Permission> + '_ {
        self.0.iter().copied()
    }

    /// How many permissions there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl FromIterator<Permission> for Permissions {
    fn from_iter<I: IntoIterator<Item = Permission>>(iter: I) -> Self {
        let mut set = Self::new();
        for permission in iter {
            set.insert(permission);
        }
        set
    }
}

impl<const N: usize> From<[Permission; N]> for Permissions {
    fn from(permissions: [Permission; N]) -> Self {
        permissions.into_iter().collect()
    }
}

impl fmt::Display for Permissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for permission in &self.0 {
            write!(f, "{}", permission.letter())?;
        }
        Ok(())
    }
}

impl fmt::Debug for Permissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Permissions({:?})", self.to_string())
    }
}

impl Serialize for Permissions {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Permissions {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // `null` as none: the bank leaves optional strings out or sends them empty.
        Ok(Option::<String>::deserialize(deserializer)?
            .map(|letters| Self::from_letters(&letters))
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_round_trip() {
        let all = "psfSFjAdmc";
        let set = Permissions::from_letters(all);
        assert_eq!(set.len(), 10);
        assert_eq!(set.to_string(), all);
        assert!(set.iter().all(|p| !matches!(p, Permission::Other(_))));
        assert_eq!(Permission::from_letter('i'), Permission::Other('i'));
        assert_eq!(Permission::Other('i').letter(), 'i');
    }

    #[test]
    fn repeats_count_once() {
        assert_eq!(Permissions::from_letters("pps").to_string(), "ps");
        let mut set = Permissions::from([Permission::Jars]);
        assert!(!set.insert(Permission::Jars));
        assert_eq!(format!("{set:?}"), r#"Permissions("j")"#);
        // A known letter through `Other` is the same permission, never sent twice.
        assert!(!set.insert(Permission::Other('j')));
        let set = Permissions::from([Permission::Other('s'), Permission::PersonalAccounts]);
        assert_eq!(set.to_string(), "s");
        assert!(set.contains(Permission::Other('s')));
    }

    #[test]
    fn serde_is_the_letters() {
        let set: Permissions = serde_json::from_str(r#""psf""#).unwrap();
        assert_eq!(serde_json::to_string(&set).unwrap(), r#""psf""#);
        let none: Permissions = serde_json::from_str("null").unwrap();
        assert!(none.is_empty());
    }
}

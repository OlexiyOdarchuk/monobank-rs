//! Identifiers as their own types, so one kind of id cannot be passed for another.

/// Declares a newtype over `String` for an identifier the bank hands out (an account,
/// an invoice, a jar).
///
/// The type gets `Clone`, `PartialEq`, `Eq`, `Hash`, `PartialOrd`, `Ord`, `new`,
/// `as_str`, `Display`, `AsRef<str>`, `From<String>`, `From<&str>`, and serde as a
/// plain string. It also gets a derived `Debug`, unless the first attribute is
/// `#[no_debug]`: then write a `Debug` that masks it, for an id that is personal data
/// (`Display` and `as_str` still give the value). Any text is accepted: the bank
/// decides what is valid, and the transport refuses an empty path parameter before
/// sending.
///
/// ```
/// monobank_core::id_type! {
///     /// The id of an invoice (`invoiceId`).
///     pub struct InvoiceId;
/// }
///
/// monobank_core::id_type! {
///     #[no_debug]
///     /// A card number mask (`maskedPan`): personal data.
///     pub struct MaskedPan;
/// }
///
/// impl std::fmt::Debug for MaskedPan {
///     fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
///         f.write_str("MaskedPan(***)")
///     }
/// }
///
/// let id: InvoiceId = serde_json::from_str(r#""p2_9ZgpZVsl3""#).unwrap();
/// assert_eq!(id.as_str(), "p2_9ZgpZVsl3");
/// assert_eq!(format!("{id:?}"), r#"InvoiceId("p2_9ZgpZVsl3")"#);
/// assert_eq!(format!("{:?}", MaskedPan::new("537541******1234")), "MaskedPan(***)");
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! id_type {
    (
        #[no_debug]
        $(#[$meta:meta])*
        $vis:vis struct $name:ident;
    ) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        $vis struct $name($crate::__private::String);

        $crate::id_type!(@impl $name);
    };
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident;
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
        $vis struct $name($crate::__private::String);

        $crate::id_type!(@impl $name);
    };
    (@impl $name:ident) => {
        impl $name {
            /// Wraps an id as the bank writes it.
            #[must_use]
            pub fn new(id: impl ::core::convert::Into<$crate::__private::String>) -> Self {
                Self(id.into())
            }

            /// The id as the bank writes it.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl ::core::convert::AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl ::core::convert::From<$crate::__private::String> for $name {
            fn from(id: $crate::__private::String) -> Self {
                Self(id)
            }
        }

        impl ::core::convert::From<&str> for $name {
            fn from(id: &str) -> Self {
                Self($crate::__private::ToOwned::to_owned(id))
            }
        }

        impl $crate::__private::serde::Serialize for $name {
            fn serialize<S: $crate::__private::serde::Serializer>(
                &self,
                serializer: S,
            ) -> ::core::result::Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> $crate::__private::serde::Deserialize<'de> for $name {
            fn deserialize<D: $crate::__private::serde::Deserializer<'de>>(
                deserializer: D,
            ) -> ::core::result::Result<Self, D::Error> {
                <$crate::__private::String as $crate::__private::serde::Deserialize>::deserialize(
                    deserializer,
                )
                .map(Self)
            }
        }
    };
}

#[cfg(test)]
#[allow(
    unreachable_pub,
    reason = "the macro makes public items; the test types are private"
)]
mod tests {
    crate::id_type! {
        /// A test id.
        pub struct TestId;
    }

    crate::id_type! {
        #[no_debug]
        /// A test id with personal data.
        pub struct SecretId;
    }

    impl std::fmt::Debug for SecretId {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("SecretId(***)")
        }
    }

    #[test]
    fn round_trips_as_a_plain_string() {
        let id: TestId = serde_json::from_str(r#""a\/b""#).unwrap();
        assert_eq!(id, TestId::new("a/b"));
        assert_eq!(serde_json::to_string(&id).unwrap(), r#""a/b""#);
        assert_eq!(id.to_string(), "a/b");
        assert_eq!(id.as_ref(), "a/b");
        assert_eq!(id.as_str(), "a/b");
        assert_eq!(TestId::from(String::from("x")), TestId::from("x"));
        assert_eq!(format!("{id:?}"), r#"TestId("a/b")"#);
        assert!(serde_json::from_str::<TestId>("5").is_err());
    }

    #[test]
    fn no_debug_leaves_debug_to_the_caller() {
        let id = SecretId::new("UA213223130000026007233566001");
        assert_eq!(format!("{id:?}"), "SecretId(***)");
        assert_eq!(id.as_str(), "UA213223130000026007233566001");
    }
}

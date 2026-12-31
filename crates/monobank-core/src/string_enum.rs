//! Enums of values the bank may extend.

/// Declares an enum of the string values of a bank field, with an `Unknown(String)`
/// variant for values this version does not know, so a new value from the bank is
/// not a decode error.
///
/// The enum gets `Debug`, `Clone`, `PartialEq`, `Eq`, `Hash`, `#[non_exhaustive]`,
/// `as_str()`, `Display`, `From<&str>`, `From<String>`, `FromStr` (never fails),
/// `Serialize` and `Deserialize`, all through the wire value.
///
/// ```
/// monobank_core::string_enum! {
///     /// The status of an invoice.
///     pub enum InvoiceStatus {
///         /// Created, not paid yet.
///         Created = "created",
///         /// Paid.
///         Success = "success",
///     }
/// }
///
/// let status: InvoiceStatus = serde_json::from_str(r#""success""#).unwrap();
/// assert_eq!(status, InvoiceStatus::Success);
/// let new: InvoiceStatus = serde_json::from_str(r#""reversed""#).unwrap();
/// assert_eq!(new, InvoiceStatus::Unknown("reversed".into()));
/// assert_eq!(new.as_str(), "reversed");
/// ```
///
/// Build values with `From`/`parse`, not with `Unknown("success".into())`: that would
/// not equal `Success`.
///
/// With `#[no_report_value]` as the first line inside the macro, a report of
/// undocumented behaviour leaves out an unknown value of the enum. In a `gender` or
/// `documentType` field, which describes a person, the report also leaves out the
/// value's class and length, with or without the attribute.
#[doc(hidden)]
#[macro_export]
macro_rules! string_enum {
    (#[no_report_value] $($rest:tt)*) => {
        $crate::string_enum! { @impl note_unknown_unshown $($rest)* }
    };
    ($(#[$meta:meta])* $vis:vis enum $($rest:tt)*) => {
        $crate::string_enum! { @impl note_unknown $(#[$meta])* $vis enum $($rest)* }
    };
    (
        @impl $note:ident
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident = $wire:literal
            ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        $vis enum $name {
            $(
                $(#[$variant_meta])*
                #[doc = concat!("\n\nWire value: `\"", $wire, "\"`.")]
                $variant,
            )*
            /// A value this version of the SDK does not know yet, exactly as the bank
            /// sent it.
            Unknown($crate::__private::String),
        }

        impl $name {
            /// The value as the bank writes it.
            #[must_use]
            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $wire,)*
                    Self::Unknown(value) => value,
                }
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::core::convert::From<&str> for $name {
            fn from(value: &str) -> Self {
                match value {
                    $($wire => Self::$variant,)*
                    other => Self::Unknown($crate::__private::ToOwned::to_owned(other)),
                }
            }
        }

        impl ::core::convert::From<$crate::__private::String> for $name {
            fn from(value: $crate::__private::String) -> Self {
                match value.as_str() {
                    $($wire => Self::$variant,)*
                    _ => Self::Unknown(value),
                }
            }
        }

        impl ::core::str::FromStr for $name {
            type Err = ::core::convert::Infallible;

            fn from_str(value: &str) -> ::core::result::Result<Self, Self::Err> {
                ::core::result::Result::Ok(Self::from(value))
            }
        }

        impl $crate::__private::serde::Serialize for $name {
            fn serialize<S: $crate::__private::serde::Serializer>(
                &self,
                serializer: S,
            ) -> ::core::result::Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> $crate::__private::serde::Deserialize<'de> for $name {
            fn deserialize<D: $crate::__private::serde::Deserializer<'de>>(
                deserializer: D,
            ) -> ::core::result::Result<Self, D::Error> {
                // The report code learns that this is an enum, and of a value kept as
                // `Unknown` (a thread-local flag; nothing happens unless the SDK is
                // watching the decode).
                $crate::__private::note_enum();
                let value = Self::from(
                    <$crate::__private::String as $crate::__private::serde::Deserialize>::deserialize(
                        deserializer,
                    )?,
                );
                if let Self::Unknown(unknown) = &value {
                    $crate::__private::$note(unknown);
                }
                ::core::result::Result::Ok(value)
            }
        }
    };
}

#[cfg(test)]
#[allow(
    unreachable_pub,
    reason = "the macro makes public items; the test enum is private"
)]
mod tests {
    crate::string_enum! {
        /// A test enum.
        pub enum Status {
            /// First.
            Created = "created",
            /// Second.
            InProcess = "in_process",
        }
    }

    #[test]
    fn known_and_unknown_values() {
        let s: Status = serde_json::from_str(r#""in_process""#).unwrap();
        assert_eq!(s, Status::InProcess);
        assert_eq!(serde_json::to_string(&s).unwrap(), r#""in_process""#);
        let u: Status = serde_json::from_str(r#""brand_new""#).unwrap();
        assert_eq!(u, Status::Unknown("brand_new".to_owned()));
        assert_eq!(serde_json::to_string(&u).unwrap(), r#""brand_new""#);
        assert_eq!(u.to_string(), "brand_new");
        assert_eq!("created".parse::<Status>(), Ok(Status::Created));
        assert_eq!(Status::from(String::from("created")), Status::Created);
        assert_eq!(Status::Created.as_str(), "created");
        assert!(serde_json::from_str::<Status>("5").is_err());
    }
}

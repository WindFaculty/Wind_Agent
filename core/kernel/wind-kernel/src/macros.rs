//! Shared serialization boilerplate (P13).
//!
//! Capability crates own their durable state vocabulary (`TurnState`,
//! `SessionState`, `ApprovalState`, ...). The representation contract is
//! identical across capabilities and part of the persisted/wire schema:
//! uppercase `SCREAMING_SNAKE` text, total parsing (unknown values are never
//! guessed) and lossless serde round-tripping.
//!
//! This macro only carries that boilerplate; it contains no business concept.

/// Define a durable string state enum.
///
/// ```ignore
/// wind_kernel::string_enum!(
///     /// Turn lifecycle state.
///     TurnState {
///         Created => "CREATED",
///         Running => "RUNNING",
///     }
/// );
/// ```
#[macro_export]
macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub const fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }

            /// Parse a persisted value; unknown values are never guessed.
            pub fn parse(value: &str) -> Option<Self> {
                match value { $($text => Some($name::$variant),)+ _ => None }
            }
        }

        impl ::std::fmt::Display for $name {
            fn fmt(&self, f: &mut ::std::fmt::Formatter<'_>) -> ::std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(
                deserializer: D,
            ) -> Result<Self, D::Error> {
                let raw = <String as ::serde::Deserialize>::deserialize(deserializer)?;
                Self::parse(&raw)
                    .ok_or_else(|| ::serde::de::Error::custom(::std::format!("unknown state: {raw}")))
            }
        }
    };
}

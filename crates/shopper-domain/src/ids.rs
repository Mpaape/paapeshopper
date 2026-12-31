use serde::{Deserialize, Serialize};
use std::fmt;

use crate::error::DomainError;

fn valid_prefixed(value: &str, prefix: &str) -> bool {
    if value.len() > 64 || !value.starts_with(prefix) {
        return false;
    }
    let rest = &value[prefix.len()..];
    !rest.is_empty()
        && rest.len() <= 32
        && rest
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

macro_rules! prefixed_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub const PREFIX: &'static str = $prefix;

            /// Parses an existing identifier, checking its prefix and charset.
            pub fn parse(value: impl AsRef<str>) -> Result<Self, DomainError> {
                let value = value.as_ref();
                if valid_prefixed(value, Self::PREFIX) {
                    Ok(Self(value.to_owned()))
                } else {
                    Err(DomainError::invalid(format!(
                        "invalid identifier: expected {} followed by lowercase letters and digits (at most 64 characters)",
                        Self::PREFIX
                    )))
                }
            }

            /// Builds an identifier from the random/time part produced at the edge.
            pub fn from_suffix(suffix: &str) -> Result<Self, DomainError> {
                Self::parse(format!("{}{}", Self::PREFIX, suffix.to_ascii_lowercase()))
            }

            /// The value after the prefix, usable as an opaque token.
            pub fn suffix(&self) -> &str {
                &self.0[Self::PREFIX.len()..]
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl TryFrom<String> for $name {
            type Error = DomainError;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::parse(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

prefixed_id!(
    /// Internal stable identifier of a listing (`lst_...`).
    ListingId,
    "lst_"
);
prefixed_id!(ObservationId, "obs_");
prefixed_id!(OfferId, "off_");
prefixed_id!(SearchId, "srch_");
prefixed_id!(CollectionId, "col_");
prefixed_id!(WatchId, "wat_");
prefixed_id!(OccurrenceId, "occ_");
prefixed_id!(AccountId, "acc_");
prefixed_id!(SavedSearchId, "sav_");
prefixed_id!(TokenId, "tok_");
prefixed_id!(AuditId, "aud_");
prefixed_id!(JobId, "job_");
prefixed_id!(MediaId, "med_");
prefixed_id!(HistoryId, "his_");
prefixed_id!(FavoriteId, "fav_");
prefixed_id!(DeviceId, "dev_");
prefixed_id!(PictureId, "pic_");
prefixed_id!(RequestId, "req_");
prefixed_id!(DraftId, "drf_");
prefixed_id!(PhotoId, "pho_");

/// Slug of a source (`loja-exemplo`): lowercase letters, digits and hyphens,
/// 2 to 48 characters, starting with a letter or digit and not ending in `-`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SourceId(String);

impl SourceId {
    pub fn parse(value: impl AsRef<str>) -> Result<Self, DomainError> {
        let value = value.as_ref();
        let bytes = value.as_bytes();
        let valid = (2..=48).contains(&bytes.len())
            && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
            && !value.ends_with('-')
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(DomainError::invalid(format!(
                "invalid source id '{value}': lowercase letters, digits and hyphens, 2 to 48 characters"
            )))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SourceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for SourceId {
    type Error = DomainError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<SourceId> for String {
    fn from(value: SourceId) -> Self {
        value.0
    }
}

/// Opaque key of a person, as given by paapeOS (`X-Paapeos-Person`) or by a
/// token owner. It is never a display name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct PersonId(String);

impl PersonId {
    pub fn parse(value: impl AsRef<str>) -> Result<Self, DomainError> {
        let value = value.as_ref();
        let valid = (1..=64).contains(&value.len())
            && value.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'@')
            });
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(DomainError::invalid(
                "invalid person key: 1 to 64 letters, digits or - _ . : @",
            ))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PersonId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for PersonId {
    type Error = DomainError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl From<PersonId> for String {
    fn from(value: PersonId) -> Self {
        value.0
    }
}

/// Deterministic lowercase suffix for a new identifier. Randomness is injected
/// by the caller so the domain layer stays free of clocks and entropy.
pub fn id_suffix(entropy: u128) -> String {
    // Crockford base32 of 128 bits, lowercase, 26 characters.
    const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let mut out = String::with_capacity(26);
    let mut rest = entropy;
    for _ in 0..26 {
        out.push(ALPHABET[(rest & 0x1f) as usize] as char);
        rest >>= 5;
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_id_round_trip() {
        let id = ListingId::from_suffix("01jabcdefghjkmnpqrstvwxyz0").unwrap();
        assert_eq!(id.as_str(), "lst_01jabcdefghjkmnpqrstvwxyz0");
        assert_eq!(ListingId::parse(id.as_str()).unwrap(), id);
        assert!(ListingId::parse("wat_01jabcdefghjkmnpqrstvwxyz0").is_err());
        assert!(ListingId::parse("lst_ABC").is_err());
        assert!(ListingId::parse("lst_").is_err());
    }

    #[test]
    fn source_id_rules() {
        assert!(SourceId::parse("loja-exemplo").is_ok());
        assert!(SourceId::parse("a1").is_ok());
        assert!(SourceId::parse("a").is_err());
        assert!(SourceId::parse("-loja").is_err());
        assert!(SourceId::parse("loja-").is_err());
        assert!(SourceId::parse("Loja").is_err());
        assert!(SourceId::parse("loja_exemplo").is_err());
    }

    #[test]
    fn person_key_rules() {
        assert!(PersonId::parse("ana").is_ok());
        assert!(PersonId::parse("opaque:key-1").is_ok());
        assert!(PersonId::parse("").is_err());
        assert!(PersonId::parse("with space").is_err());
        assert!(PersonId::parse("a".repeat(65)).is_err());
    }

    #[test]
    fn suffix_is_26_lowercase_characters() {
        let s = id_suffix(0);
        assert_eq!(s.len(), 26);
        assert!(s
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
    }
}

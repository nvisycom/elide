//! [`AuditDigest`]: a BLAKE3 digest, the link in an entity's audit DAG.

use std::fmt;
use std::hash::Hash;
use std::str::FromStr;

#[cfg(feature = "serde")]
use serde::de::Error as _;
#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Error, Result};

/// A 32-byte BLAKE3 digest that links and verifies an audit trail's events.
///
/// The tamper-evident link in an [`AuditLog`] DAG: each [`AuditEvent`] hashes
/// its payload together with its parents' hashes, so altering any event breaks
/// every event downstream of it. Displays and (with the `serde` feature)
/// (de)serializes as lowercase hex, and [parses] back from it.
///
/// The all-zero hash is [`GENESIS`], the link an origin event (one with no
/// parents) chains from.
///
/// [`AuditLog`]: crate::audit::AuditLog
/// [`AuditEvent`]: crate::audit::AuditEvent
/// [parses]: FromStr
/// [`GENESIS`]: AuditDigest::GENESIS
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize), serde(transparent))]
#[cfg_attr(
    feature = "schema",
    derive(schemars::JsonSchema),
    schemars(transparent)
)]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "A 32-byte BLAKE3 digest, in lowercase hex, that links and verifies an audit \
        trail's events.\n\
        \n\
        Each event hashes its payload together with its parents' hashes, so altering \
        an event breaks the hash of every event descended from it. The all-zero \
        hash is the link an origin event (one with no parents) chains from."
    )
)]
pub struct AuditDigest(#[cfg_attr(feature = "schema", schemars(with = "String"))] HexBytes);

impl AuditDigest {
    /// The genesis link: the all-zero hash an origin event chains from.
    pub const GENESIS: Self = Self(HexBytes([0u8; 32]));

    /// The hash with the raw 32 digest `bytes`, as [`as_bytes`] returns them.
    ///
    /// [`as_bytes`]: Self::as_bytes
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(HexBytes(bytes))
    }

    /// The raw 32 digest bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0.0
    }
}

impl FromStr for AuditDigest {
    type Err = Error;

    /// Accepts the 64 hex digits [`Display`] writes, in either case.
    ///
    /// [`Display`]: fmt::Display
    fn from_str(hex: &str) -> Result<Self> {
        let mut bytes = [0u8; 32];
        hex::decode_to_slice(hex, &mut bytes)
            .map_err(|error| Error::malformed(format!("audit hash: {error}")))?;
        Ok(Self::from_bytes(bytes))
    }
}

impl fmt::Debug for AuditDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AuditDigest({self})")
    }
}

impl fmt::Display for AuditDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0.0))
    }
}

/// The 32 digest bytes, serialized as a lowercase-hex string so a serialized
/// trail is human-readable and diff-friendly.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct HexBytes([u8; 32]);

#[cfg(feature = "serde")]
impl Serialize for HexBytes {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&hex::encode(self.0))
    }
}

#[cfg(feature = "serde")]
impl<'de> Deserialize<'de> for HexBytes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let hex = String::deserialize(deserializer)?;
        let hash: AuditDigest = hex.parse().map_err(D::Error::custom)?;
        Ok(hash.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::AuditHash;

    #[test]
    fn a_hash_parses_back_from_its_hex() {
        let hash = "a".digest();
        assert_eq!(hash.to_string().parse::<AuditDigest>().unwrap(), hash);
        assert_eq!(
            hash.to_string()
                .to_uppercase()
                .parse::<AuditDigest>()
                .unwrap(),
            hash
        );
        assert_eq!(AuditDigest::from_bytes(*hash.as_bytes()), hash);
    }

    #[test]
    fn a_malformed_hash_is_refused() {
        let hex = AuditDigest::GENESIS.to_string();
        for bad in ["", &hex[1..], &format!("{hex}00"), &hex.replace('0', "g")] {
            assert!(bad.parse::<AuditDigest>().is_err(), "{bad:?}");
        }
    }
}

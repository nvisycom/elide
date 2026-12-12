//! [`AuditHash`]: a BLAKE3 digest, the link in an entity's audit DAG.

use std::fmt;
use std::hash::Hash;
use std::ops::Range;
use std::str::FromStr;

#[cfg(feature = "serde")]
use serde::de::Error as _;
#[cfg(feature = "serde")]
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::primitive::ComponentId;
use crate::{Error, Result};

/// A 32-byte BLAKE3 digest that links and verifies an audit trail's events.
///
/// The tamper-evident link in an [`AuditLog`] DAG: each [`AuditEvent`] hashes
/// its payload together with its parents' hashes, so altering any event breaks
/// every event downstream of it. Displays and (with the `serde` feature)
/// (de)serializes as lowercase hex, and [parses] back from it.
///
/// The all-zero hash is [`GENESIS`], the link an origin
/// event (one with no parents) chains from.
///
/// [`AuditLog`]: crate::audit::AuditLog
/// [`AuditEvent`]: crate::audit::AuditEvent
/// [parses]: FromStr
/// [`GENESIS`]: AuditHash::GENESIS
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
pub struct AuditHash(#[cfg_attr(feature = "schema", schemars(with = "String"))] HexBytes);

impl AuditHash {
    /// The genesis link: the all-zero hash an origin event chains from.
    pub const GENESIS: Self = Self(HexBytes([0u8; 32]));

    /// The hash with the raw 32 digest `bytes`, as [`as_bytes`]
    /// returns them.
    ///
    /// [`as_bytes`]: Self::as_bytes
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(HexBytes(bytes))
    }

    /// The raw 32 digest bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0.0
    }

    /// The digest of `fields` in order, each length-prefixed so no two lists
    /// of fields share one (`["ab", "c"]` differs from `["a", "bc"]`).
    pub fn of_fields<F: AsRef<[u8]>>(fields: impl IntoIterator<Item = F>) -> Self {
        AuditHasher::new().fields(fields)
    }
}

/// Streaming builder for an [`AuditHash`]: audit payloads fold their fields in
/// through its methods, and [`finish`] yields the digest.
///
/// Feeds a BLAKE3 hasher directly, no intermediate buffer is allocated.
/// [`bytes`] / [`opt`] length-prefix each field so
/// concatenated fields cannot be confused across a boundary (`"ab" + "c"`
/// differs from `"a" + "bc"`); [`raw`] / [`byte`] write
/// fixed-width spine values that need no delimiter.
///
/// [`finish`]: AuditHasher::finish
/// [`bytes`]: Self::bytes
/// [`opt`]: Self::opt
/// [`raw`]: Self::raw
/// [`byte`]: Self::byte
pub(crate) struct AuditHasher(blake3::Hasher);

impl AuditHasher {
    /// A fresh hasher with nothing folded in yet.
    pub(crate) fn new() -> Self {
        Self(blake3::Hasher::new())
    }

    /// Fold in raw bytes with no length prefix, for fixed-width spine values
    /// (a hash, a little-endian integer) whose width is known, so no delimiter
    /// is needed.
    pub(crate) fn raw(&mut self, bytes: &[u8]) -> &mut Self {
        self.0.update(bytes);
        self
    }

    /// Fold in a single byte (a discriminant, a presence flag, a bool).
    pub(crate) fn byte(&mut self, byte: u8) -> &mut Self {
        self.0.update(&[byte]);
        self
    }

    /// Fold in a length-prefixed byte string, so a field boundary is
    /// unambiguous.
    pub(crate) fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        self.raw(&(bytes.len() as u64).to_le_bytes());
        self.raw(bytes)
    }

    /// Fold in an optional byte string: a presence byte, then the value if
    /// present.
    pub(crate) fn opt(&mut self, value: Option<&[u8]>) -> &mut Self {
        match value {
            Some(bytes) => {
                self.byte(1);
                self.bytes(bytes)
            }
            None => self.byte(0),
        }
    }

    /// Fold in a component's identity: its name, then its version.
    pub(crate) fn component(&mut self, id: &ComponentId) -> &mut Self {
        self.bytes(id.name.as_bytes());
        self.bytes(id.version.as_bytes())
    }

    /// Fold in an optional byte range: a presence byte, then its bounds if
    /// present.
    pub(crate) fn range(&mut self, range: Option<&Range<usize>>) -> &mut Self {
        match range {
            Some(range) => self
                .byte(1)
                .raw(&(range.start as u64).to_le_bytes())
                .raw(&(range.end as u64).to_le_bytes()),
            None => self.byte(0),
        }
    }

    /// Fold in `fields` in order, each length-prefixed, then their count, and
    /// finish.
    fn fields<F: AsRef<[u8]>>(mut self, fields: impl IntoIterator<Item = F>) -> AuditHash {
        let mut count = 0u64;
        for field in fields {
            self.bytes(field.as_ref());
            count += 1;
        }
        self.raw(&count.to_le_bytes());
        self.finish()
    }

    /// Finish hashing and return the digest.
    pub(crate) fn finish(&self) -> AuditHash {
        AuditHash(HexBytes(*self.0.finalize().as_bytes()))
    }
}

impl FromStr for AuditHash {
    type Err = Error;

    /// Accepts the 64 hex digits [`Display`] writes, in either
    /// case.
    ///
    /// [`Display`]: fmt::Display
    fn from_str(hex: &str) -> Result<Self> {
        let mut bytes = [0u8; 32];
        hex::decode_to_slice(hex, &mut bytes)
            .map_err(|error| Error::malformed(format!("audit hash: {error}")))?;
        Ok(Self::from_bytes(bytes))
    }
}

impl fmt::Debug for AuditHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AuditHash({self})")
    }
}

impl fmt::Display for AuditHash {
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
        let hash: AuditHash = hex.parse().map_err(D::Error::custom)?;
        Ok(hash.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_parses_back_from_its_hex() {
        let hash = AuditHash::of_fields(["a", "b"]);
        assert_eq!(hash.to_string().parse::<AuditHash>().unwrap(), hash);
        assert_eq!(
            hash.to_string()
                .to_uppercase()
                .parse::<AuditHash>()
                .unwrap(),
            hash
        );
        assert_eq!(AuditHash::from_bytes(*hash.as_bytes()), hash);
    }

    #[test]
    fn a_malformed_hash_is_refused() {
        let hex = AuditHash::GENESIS.to_string();
        for bad in ["", &hex[1..], &format!("{hex}00"), &hex.replace('0', "g")] {
            assert!(bad.parse::<AuditHash>().is_err(), "{bad:?}");
        }
    }
}

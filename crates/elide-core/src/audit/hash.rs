//! [`AuditHash`]: a value an audit hash can cover.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::ops::Range;

pub use elide_macros::AuditHash;
use hipstr::HipStr;
use uuid::Uuid;

use super::AuditDigest;

/// A value an [`AuditDigest`] can cover, by a stable byte encoding.
///
/// Locations, audit payloads, and enrichment artifacts implement it so an
/// audit trail or a stored value hashes exactly the values it holds. An
/// implementation writes the fields that define the value, in a fixed order,
/// through [`AuditHasher::write`].
///
/// Derive it with `#[derive(AuditHash)]`: a struct writes its fields in
/// declaration order, and an enum writes a tag byte, then its variant's fields.
/// The tag is the variant's `#[audit_hash(tag = N)]`, else its explicit
/// discriminant, else the tag of the variant before it plus one, from `0`; it
/// is an integer literal that fits in a byte, and no two variants share one. A
/// field marked `#[audit_hash(skip)]` is left out. Reordering fields, or
/// variants whose tags are not pinned, changes the hash.
///
/// The encoding is self-delimiting, so values written one after another never
/// run together:
///
/// - integers are written little-endian at their full width, a `usize` as a
///   `u64`, and a `bool` as one byte;
/// - a string, slice or `Vec` is written as its length, then its items, and a
///   `BTreeMap` as its length, then each key and value in key order;
/// - an `Option` is written as a presence byte, then its value if present;
/// - a pair is written as its first value, then its second.
///
/// Floating-point numbers do not implement it. A float can read back from a
/// serialized form one step off, which would change the hash of a value that
/// did not change. A fractional value is held in fixed-point steps instead,
/// such as a [`Confidence`] in millionths, and digested as those steps.
///
/// [`Confidence`]: crate::primitive::Confidence
pub trait AuditHash {
    /// Fold this value into `hasher`.
    fn hash_into(&self, hasher: &mut AuditHasher);

    /// The digest of this value alone.
    fn digest(&self) -> AuditDigest {
        let mut hasher = AuditHasher::new();
        self.hash_into(&mut hasher);
        hasher.finish()
    }
}

/// Streaming builder for an [`AuditDigest`].
///
/// A value folds in through [`write`], and [`finish`] yields the digest. Only
/// an [`AuditHash`] value can be written, and floating-point numbers are not
/// [`AuditHash`], so no digest depends on how a float reads back from a
/// serialized form. Feeds a BLAKE3 hasher directly, with no intermediate
/// buffer.
///
/// [`write`]: Self::write
/// [`finish`]: Self::finish
pub struct AuditHasher(blake3::Hasher);

impl AuditHasher {
    /// A fresh hasher with nothing folded in yet.
    #[must_use]
    pub fn new() -> Self {
        Self(blake3::Hasher::new())
    }

    /// Fold in `value`, in its [`AuditHash`] encoding.
    pub fn write<T: AuditHash + ?Sized>(&mut self, value: &T) -> &mut Self {
        value.hash_into(self);
        self
    }

    /// Fold in raw bytes with no length prefix, for fixed-width spine values (a
    /// hash, a little-endian integer) whose width is known, so no delimiter is
    /// needed.
    pub(crate) fn raw(&mut self, bytes: &[u8]) -> &mut Self {
        self.0.update(bytes);
        self
    }

    /// Fold in a single byte (a discriminant, a presence flag, a bool).
    pub(crate) fn byte(&mut self, byte: u8) -> &mut Self {
        self.0.update(&[byte]);
        self
    }

    /// Fold in a byte string: its length, then its bytes.
    ///
    /// The encoding a `[u8]` slice has as an [`AuditHash`], written in one
    /// step rather than a byte at a time.
    pub fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        self.raw(&(bytes.len() as u64).to_le_bytes());
        self.raw(bytes)
    }

    /// Finish hashing and return the digest.
    #[must_use]
    pub fn finish(&self) -> AuditDigest {
        AuditDigest::from_bytes(*self.0.finalize().as_bytes())
    }
}

impl Default for AuditHasher {
    fn default() -> Self {
        Self::new()
    }
}

macro_rules! impl_audit_hash_int {
    ($($t:ty),+ $(,)?) => {
        $(
            impl AuditHash for $t {
                fn hash_into(&self, hasher: &mut AuditHasher) {
                    hasher.raw(&self.to_le_bytes());
                }
            }
        )+
    };
}

impl_audit_hash_int!(u8, u16, u32, u64, u128, i8, i16, i32, i64, i128);

impl AuditHash for usize {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(&(*self as u64));
    }
}

impl AuditHash for bool {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.byte(u8::from(*self));
    }
}

impl AuditHash for NonZeroU32 {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(&self.get());
    }
}

impl AuditHash for str {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.bytes(self.as_bytes());
    }
}

impl AuditHash for String {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(self.as_str());
    }
}

impl AuditHash for HipStr<'_> {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(self.as_str());
    }
}

impl<T: AuditHash> AuditHash for [T] {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(&self.len());
        for item in self {
            hasher.write(item);
        }
    }
}

impl<T: AuditHash, const N: usize> AuditHash for [T; N] {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(self.as_slice());
    }
}

impl<T: AuditHash> AuditHash for Vec<T> {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(self.as_slice());
    }
}

impl<K: AuditHash, V: AuditHash> AuditHash for BTreeMap<K, V> {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(&self.len());
        for (key, value) in self {
            hasher.write(key).write(value);
        }
    }
}

impl<T: AuditHash> AuditHash for Option<T> {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        match self {
            Some(value) => hasher.byte(1).write(value),
            None => hasher.byte(0),
        };
    }
}

impl<T: AuditHash> AuditHash for Range<T> {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(&self.start).write(&self.end);
    }
}

impl<A: AuditHash, B: AuditHash> AuditHash for (A, B) {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(&self.0).write(&self.1);
    }
}

impl<A: AuditHash, B: AuditHash, C: AuditHash> AuditHash for (A, B, C) {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(&self.0).write(&self.1).write(&self.2);
    }
}

impl<T: AuditHash + ToOwned + ?Sized> AuditHash for Cow<'_, T> {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.write(&**self);
    }
}

impl<T: AuditHash + ?Sized> AuditHash for &T {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        (**self).hash_into(hasher);
    }
}

impl AuditHash for Uuid {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.raw(self.as_bytes());
    }
}

impl AuditHash for AuditDigest {
    fn hash_into(&self, hasher: &mut AuditHasher) {
        hasher.raw(self.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_strings_do_not_run_together() {
        assert_ne!(["ab", "c"].digest(), ["a", "bc"].digest());
    }

    #[test]
    fn an_absent_value_differs_from_a_present_zero() {
        assert_ne!(None::<u32>.digest(), Some(0u32).digest());
    }

    /// A derived enum writes its tag, then its fields; a field named `hasher`
    /// is hashed like any other.
    #[test]
    fn a_derived_variant_writes_its_tag_then_its_fields() {
        #[derive(AuditHash)]
        enum Kind {
            Entry {
                hasher: u8,
            },
            #[audit_hash(tag = 7)]
            Other,
        }

        let mut expected = AuditHasher::new();
        expected.write(&0u8).write(&3u8);
        assert_eq!(Kind::Entry { hasher: 3 }.digest(), expected.finish());
        assert_eq!(Kind::Other.digest(), 7u8.digest());
    }
}

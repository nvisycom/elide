//! [`Sha2Algorithm`]: the SHA-2 digest width shared by the hashing
//! operators.

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// Which SHA-2 variant a hashing operator uses: SHA-256 or SHA-512.
///
/// Shared by [`Sha2Hash`] (unkeyed digest) and [`HmacHash`] (keyed HMAC):
/// both pick the same underlying width, so the choice lives in one enum
/// rather than one per operator.
///
/// [`Sha2Hash`]: super::Sha2Hash
/// [`HmacHash`]: super::HmacHash
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(
        description = "Which SHA-2 width a hashing operator uses: SHA-256 or SHA-512, for the plain \
        SHA-2 hash and the HMAC hash alike."
    )
)]
pub enum Sha2Algorithm {
    /// SHA-256, 32-byte digest, 64-char hex.
    #[default]
    Sha256,
    /// SHA-512, 64-byte digest, 128-char hex.
    Sha512,
}

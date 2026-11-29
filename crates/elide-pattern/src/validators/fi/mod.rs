//! Post-match validators for Finnish identifiers: the HETU personal identity
//! code.
//!
//! Registered under the [`ValidatorRegistry::builtin`] set with
//! dotted names, `"fi.hetu"`.
//!
//! [`ValidatorRegistry::builtin`]: super::ValidatorRegistry::builtin

mod hetu;

pub use self::hetu::hetu;

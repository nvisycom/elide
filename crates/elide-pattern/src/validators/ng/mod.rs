//! Post-match validators for Nigerian identifiers: the national ID number
//! (NIN).
//!
//! Registered under the [`ValidatorRegistry::builtin`] set with
//! dotted names, `"ng.nin"`.
//!
//! [`ValidatorRegistry::builtin`]: super::ValidatorRegistry::builtin

mod nin;

pub use self::nin::nin;

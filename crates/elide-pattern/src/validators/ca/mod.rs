//! Post-match validators for Canadian identifiers: the Social Insurance Number.
//!
//! Registered under the [`ValidatorRegistry::builtin`] set with
//! dotted names, `"ca.sin"`.
//!
//! [`ValidatorRegistry::builtin`]: super::ValidatorRegistry::builtin

mod sin;

pub use self::sin::sin;

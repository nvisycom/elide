//! Post-match validators for Thai identifiers: the 13-digit national ID number.
//!
//! Registered under the [`ValidatorRegistry::builtin`] set with
//! dotted names, `"th.national_id"`.
//!
//! [`ValidatorRegistry::builtin`]: super::ValidatorRegistry::builtin

mod national_id;

pub use self::national_id::national_id;

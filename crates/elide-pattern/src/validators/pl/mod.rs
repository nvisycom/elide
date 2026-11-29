//! Post-match validators for Polish identifiers: PESEL, REGON, NRB, and NIP.
//!
//! Registered under the [`ValidatorRegistry::builtin`] set with
//! dotted names, `"pl.pesel"`, `"pl.nip"`, `"pl.regon"`, `"pl.nrb"`.
//!
//! [`ValidatorRegistry::builtin`]: super::ValidatorRegistry::builtin

mod nip;
mod nrb;
mod pesel;
mod regon;

pub use self::nip::nip;
pub use self::nrb::nrb;
pub use self::pesel::pesel;
pub use self::regon::regon;

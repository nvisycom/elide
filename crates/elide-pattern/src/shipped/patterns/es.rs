//! Spain, patterns scoped to ES jurisdictional formats.
//!
//! See `assets/PRESIDIO.md` for third-party attribution.

use super::shipped_pattern;
use crate::Pattern;

shipped_pattern!(
    /// The Spanish NIF/DNI pattern: an 8-digit national ID and a mod-23 letter.
    fn nif from "../../../assets/patterns/es/identity/nif.toml"
);
shipped_pattern!(
    /// The Spanish NIE pattern: a foreign-resident ID with an `X`, `Y`, or `Z`
    /// prefix.
    fn nie from "../../../assets/patterns/es/identity/nie.toml"
);
shipped_pattern!(
    /// The Spanish passport pattern: three letters followed by six digits.
    fn passport from "../../../assets/patterns/es/identity/passport.toml"
);
shipped_pattern!(
    /// CIF, the Spanish company tax ID, with an entity-class letter.
    ///
    /// The entity-class letter + 7 digits + a control character (digit or
    /// letter per class).
    fn cif from "../../../assets/patterns/es/finance/cif.toml"
);
shipped_pattern!(
    /// Código postal, 5-digit postal code (province 01-52 in
    /// the leading pair).
    fn codigo_postal from "../../../assets/patterns/es/contact/codigo_postal.toml"
);

/// Every built-in Spanish pattern: NIF, NIE, CIF, passport, and postal code.
#[must_use]
pub fn all() -> Vec<Pattern> {
    vec![nif(), nie(), passport(), cif(), codigo_postal()]
}

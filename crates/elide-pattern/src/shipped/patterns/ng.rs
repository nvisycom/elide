//! Nigeria, patterns scoped to NG jurisdictional formats.
//!
//! See `assets/PRESIDIO.md` for third-party attribution.

use super::shipped_pattern;
use crate::Pattern;

shipped_pattern!(
    /// NIN, 11-digit National Identification Number with
    /// Verhoeff checksum.
    fn nin from "../../../assets/patterns/ng/identity/nin.toml"
);
shipped_pattern!(
    /// Nigerian vehicle registration: LGA letters, digits, and a year/batch
    /// code.
    ///
    /// 3-letter LGA + 3 digits + 2-letter year/batch (current 2011+ format).
    fn vehicle_registration from "../../../assets/patterns/ng/vehicle/registration.toml"
);

/// Every built-in Nigerian pattern: the NIN and vehicle registration.
#[must_use]
pub fn all() -> Vec<Pattern> {
    vec![nin(), vehicle_registration()]
}

//! Australia, patterns scoped to AU jurisdictional formats.
//!
//! See `assets/PRESIDIO.md` for third-party attribution.

use super::shipped_pattern;
use crate::Pattern;

shipped_pattern!(
    /// ABN, 11-digit Australian Business Number with mod-89
    /// weighted checksum.
    fn abn from "../../../assets/patterns/au/finance/abn.toml"
);
shipped_pattern!(
    /// ACN, 9-digit Australian Company Number with mod-10
    /// weighted checksum.
    fn acn from "../../../assets/patterns/au/finance/acn.toml"
);
shipped_pattern!(
    /// Medicare, the 10-digit Australian Medicare card number.
    ///
    /// Prefix 2-6, with a weighted mod-10 check.
    fn medicare from "../../../assets/patterns/au/health/medicare.toml"
);
shipped_pattern!(
    /// TFN, 9-digit Australian Tax File Number with mod-11
    /// weighted checksum.
    fn tfn from "../../../assets/patterns/au/identity/tfn.toml"
);

/// Every built-in Australian pattern: ABN, ACN, Medicare number, and TFN.
#[must_use]
pub fn all() -> Vec<Pattern> {
    vec![abn(), acn(), medicare(), tfn()]
}

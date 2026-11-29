//! United States, patterns scoped to US jurisdictional formats.

use super::shipped_pattern;
use crate::Pattern;

shipped_pattern!(
    /// US bank routing numbers (ABA RTN, mod-10 validated).
    fn bank_routing from "../../../assets/patterns/us/finance/bank_routing.toml"
);
shipped_pattern!(
    /// The US Social Security number pattern, as `AAA-GG-SSSS` or nine bare
    /// digits.
    fn ssn from "../../../assets/patterns/us/identity/ssn.toml"
);
shipped_pattern!(
    /// The US driver's license pattern: state shapes with a letter, not bare
    /// digits.
    ///
    /// A bare digit run is left out, as it collides with phone numbers and
    /// dates.
    fn drivers_license from "../../../assets/patterns/us/identity/drivers_license.toml"
);
shipped_pattern!(
    /// The US passport number pattern: one letter followed by eight digits.
    fn passport from "../../../assets/patterns/us/identity/passport.toml"
);
shipped_pattern!(
    /// The US postal code pattern: a five-digit ZIP code or a ZIP+4 code.
    fn postal_code from "../../../assets/patterns/us/identity/postal_code.toml"
);
shipped_pattern!(
    /// US Individual Taxpayer Identification Number (ITIN).
    fn itin from "../../../assets/patterns/us/identity/itin.toml"
);
shipped_pattern!(
    /// US National Provider Identifier (NPI, Luhn-on-80840 validated).
    fn npi from "../../../assets/patterns/us/health/npi.toml"
);
shipped_pattern!(
    /// The US Medicare Beneficiary Identifier (MBI) pattern, with or without
    /// dashes.
    fn mbi from "../../../assets/patterns/us/health/mbi.toml"
);
shipped_pattern!(
    /// US bank account numbers, 8-17 digits, confirmed by context.
    ///
    /// No checksum. A very weak score; it relies on the context-keyword boost.
    fn bank_account from "../../../assets/patterns/us/finance/bank_account.toml"
);
shipped_pattern!(
    /// US DEA registration number (medical license,
    /// checksum-validated).
    fn medical_license from "../../../assets/patterns/us/health/medical_license.toml"
);

/// Every built-in US pattern: SSN, ITIN, passport, ZIP code, NPI, and more.
#[must_use]
pub fn all() -> Vec<Pattern> {
    vec![
        bank_routing(),
        ssn(),
        drivers_license(),
        passport(),
        postal_code(),
        itin(),
        npi(),
        mbi(),
        bank_account(),
        medical_license(),
    ]
}

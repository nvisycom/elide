//! United Kingdom, patterns scoped to UK jurisdictional formats.
//!
//! See `assets/NOTICE.md` for third-party attribution.

use super::shipped_pattern;
use crate::Pattern;

shipped_pattern!(
    /// The UK NHS number pattern: ten digits with a mod-11 check digit.
    fn nhs from "../../../assets/patterns/uk/identity/nhs.toml"
);
shipped_pattern!(
    /// The UK National Insurance number pattern: two letters, six digits, a
    /// letter.
    fn nino from "../../../assets/patterns/uk/identity/nino.toml"
);
shipped_pattern!(
    /// The UK driving licence number pattern: the 16-character DVLA format.
    fn driving_licence from "../../../assets/patterns/uk/identity/driving_licence.toml"
);
shipped_pattern!(
    /// The UK postcode pattern in the BS7666 format, plus the special `GIR
    /// 0AA`.
    fn postcode from "../../../assets/patterns/uk/contact/postcode.toml"
);
shipped_pattern!(
    /// UK vehicle registration numbers (current, prefix, and
    /// suffix eras).
    fn vehicle_registration from "../../../assets/patterns/uk/vehicle/registration.toml"
);
shipped_pattern!(
    /// UK passport numbers (post-2015 format), confirmed by context.
    ///
    /// A weak score; it relies on the context-keyword boost.
    fn passport from "../../../assets/patterns/uk/identity/passport.toml"
);

/// Every built-in UK pattern: NHS, NINO, driving licence, postcode, and more.
#[must_use]
pub fn all() -> Vec<Pattern> {
    vec![
        nhs(),
        nino(),
        driving_licence(),
        postcode(),
        vehicle_registration(),
        passport(),
    ]
}

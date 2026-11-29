//! Germany, patterns scoped to DE jurisdictional formats.
//!
//! See `assets/PRESIDIO.md` for third-party attribution.

use super::shipped_pattern;
use crate::Pattern;

shipped_pattern!(
    /// Betriebsstättennummer (BSNR), 9-digit clinic/practice ID.
    fn bsnr from "../../../assets/patterns/de/health/bsnr.toml"
);
shipped_pattern!(
    /// Lebenslange Arztnummer (LANR), 9-digit physician ID with
    /// KBV checksum.
    fn lanr from "../../../assets/patterns/de/health/lanr.toml"
);
shipped_pattern!(
    /// Krankenversichertennummer (KVNR), statutory health
    /// insurance ID per §290 SGB V.
    fn health_insurance from "../../../assets/patterns/de/health/health_insurance.toml"
);
shipped_pattern!(
    /// Personalausweisnummer, the German ID card number, current and legacy.
    ///
    /// The nPA (post-2010 ICAO) and legacy `T`+8-digit ID card formats.
    fn id_card from "../../../assets/patterns/de/identity/id_card.toml"
);
shipped_pattern!(
    /// The German passport (Reisepassnummer) pattern, an ICAO Doc 9303 serial.
    fn passport from "../../../assets/patterns/de/identity/passport.toml"
);
shipped_pattern!(
    /// Rentenversicherungsnummer (RVNR/SVNR), the German pension insurance
    /// number.
    ///
    /// The Deutsche Rentenversicherung pension/social-security ID per VKVV § 4.
    fn social_security from "../../../assets/patterns/de/identity/social_security.toml"
);
shipped_pattern!(
    /// Steueridentifikationsnummer (Steuer-IdNr), the 11-digit German tax ID.
    ///
    /// A lifetime tax identifier with an ISO 7064 Mod 11, 10 checksum.
    fn tax_id from "../../../assets/patterns/de/identity/tax_id.toml"
);
shipped_pattern!(
    /// The German Steuernummer pattern: a regional Finanzamt tax number.
    fn tax_number from "../../../assets/patterns/de/identity/tax_number.toml"
);
shipped_pattern!(
    /// Umsatzsteuer-Identifikationsnummer (USt-IdNr), VAT
    /// identification number.
    fn vat_id from "../../../assets/patterns/de/identity/vat_id.toml"
);
shipped_pattern!(
    /// Führerscheinnummer, EU-harmonized post-2013 driving
    /// licence number.
    fn fuehrerschein from "../../../assets/patterns/de/identity/fuehrerschein.toml"
);
shipped_pattern!(
    /// Kfz-Kennzeichen, license plate (Unterscheidungszeichen +
    /// Erkennungszeichen).
    fn kfz from "../../../assets/patterns/de/vehicle/kfz.toml"
);
shipped_pattern!(
    /// The German Postleitzahl (PLZ) pattern: a five-digit postal code.
    fn plz from "../../../assets/patterns/de/contact/plz.toml"
);
shipped_pattern!(
    /// Handelsregisternummer, the German court-registered company ID.
    ///
    /// With an `HRA`/`HRB` section prefix.
    fn handelsregister from "../../../assets/patterns/de/finance/handelsregister.toml"
);

/// Every built-in German pattern: identity, health, tax, vehicle, and postal.
#[must_use]
pub fn all() -> Vec<Pattern> {
    vec![
        bsnr(),
        lanr(),
        health_insurance(),
        id_card(),
        passport(),
        social_security(),
        tax_id(),
        tax_number(),
        vat_id(),
        fuehrerschein(),
        kfz(),
        plz(),
        handelsregister(),
    ]
}

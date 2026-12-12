//! Universal patterns, apply regardless of jurisdiction.

use super::shipped_pattern;
use crate::Pattern;

shipped_pattern!(
    /// The pattern for email addresses, loosely following the RFC address
    /// syntax.
    fn email from "../../../assets/patterns/world/contact/email.toml"
);
shipped_pattern!(
    /// The pattern for international phone numbers, confirmed by
    /// libphonenumber.
    fn phone from "../../../assets/patterns/world/contact/phone.toml"
);
shipped_pattern!(
    /// The pattern for `http` and `https` URLs, up to the next whitespace.
    fn url from "../../../assets/patterns/world/contact/url.toml"
);

shipped_pattern!(
    /// The pattern for AWS access key IDs (`AKIA`, `ASIA`, …) and secret keys.
    fn aws_key from "../../../assets/patterns/world/credentials/aws_key.toml"
);
shipped_pattern!(
    /// The heuristic pattern for an API key or bearer token set beside its
    /// name.
    fn generic_api_key from "../../../assets/patterns/world/credentials/generic_api_key.toml"
);
shipped_pattern!(
    /// The pattern for GitHub personal access tokens, classic and fine-grained.
    fn github_token from "../../../assets/patterns/world/credentials/github_token.toml"
);
shipped_pattern!(
    /// The pattern for PEM, SSH2, and PuTTY private key blocks, start to end.
    fn private_key from "../../../assets/patterns/world/credentials/private_key.toml"
);
shipped_pattern!(
    /// The pattern for Stripe secret keys, live (`sk_live_`) and test
    /// (`sk_test_`).
    fn stripe_key from "../../../assets/patterns/world/credentials/stripe_key.toml"
);

shipped_pattern!(
    /// The pattern for legacy and bech32 Bitcoin addresses, checked by a
    /// validator.
    fn bitcoin_address from "../../../assets/patterns/world/finance/bitcoin_address.toml"
);
shipped_pattern!(
    /// Monetary amounts (money-formatted numbers), boosted by currency context.
    fn monetary_amount from "../../../assets/patterns/world/finance/monetary_amount.toml"
);
shipped_pattern!(
    /// The pattern for currency symbols (`$`, `€`, `£`, …), accepted only beside
    /// a monetary amount.
    fn currency_symbol from "../../../assets/patterns/world/finance/currency_symbol.toml"
);
shipped_pattern!(
    /// The pattern for payment card numbers, kept only when they pass the Luhn
    /// check.
    fn credit_card from "../../../assets/patterns/world/finance/credit_card.toml"
);
shipped_pattern!(
    /// The pattern for Ethereum addresses: `0x` followed by 40 hex digits.
    fn ethereum_address from "../../../assets/patterns/world/finance/ethereum_address.toml"
);
shipped_pattern!(
    /// The pattern for International Bank Account Numbers, checked by a
    /// validator.
    fn iban from "../../../assets/patterns/world/finance/iban.toml"
);
shipped_pattern!(
    /// The pattern for SWIFT/BIC codes, whose country segment a validator
    /// checks.
    ///
    /// An uppercase word whose 5th and 6th letters spell a country still
    /// passes, so its score stays below [`ConfidenceThreshold::BASELINE`]
    /// unless a nearby `swift` or `bic` keyword lifts it.
    ///
    /// [`ConfidenceThreshold::BASELINE`]: elide_core::primitive::ConfidenceThreshold::BASELINE
    fn swift_code from "../../../assets/patterns/world/finance/swift_code.toml"
);

shipped_pattern!(
    /// The pattern for IPv4 addresses in dotted-quad form, with an optional
    /// prefix.
    fn ipv4 from "../../../assets/patterns/world/network/ipv4.toml"
);
shipped_pattern!(
    /// The pattern for IPv6 addresses in any written form, checked by a
    /// validator.
    fn ipv6 from "../../../assets/patterns/world/network/ipv6.toml"
);
shipped_pattern!(
    /// The pattern for MAC addresses, in colon, dash, or Cisco dotted notation.
    fn mac_address from "../../../assets/patterns/world/network/mac_address.toml"
);

shipped_pattern!(
    /// The pattern for dates of birth in common written formats, checked as
    /// dates.
    fn date_of_birth from "../../../assets/patterns/world/personal/date_of_birth.toml"
);
shipped_pattern!(
    /// The pattern for date and time stamps in ISO-like formats, with optional
    /// zone.
    fn datetime from "../../../assets/patterns/world/personal/datetime.toml"
);

/// Every built-in pattern that applies regardless of jurisdiction.
#[must_use]
pub fn all() -> Vec<Pattern> {
    vec![
        email(),
        phone(),
        url(),
        aws_key(),
        generic_api_key(),
        github_token(),
        private_key(),
        stripe_key(),
        monetary_amount(),
        currency_symbol(),
        bitcoin_address(),
        credit_card(),
        ethereum_address(),
        iban(),
        swift_code(),
        ipv4(),
        ipv6(),
        mac_address(),
        date_of_birth(),
        datetime(),
    ]
}
